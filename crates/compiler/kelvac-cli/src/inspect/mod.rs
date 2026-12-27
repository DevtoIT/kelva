pub mod cdp;
pub mod mapper;
pub mod proxy;
pub mod record;
pub mod report;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::RunOptions;
use crate::config::{InspectBudgetsConfig, KelvaConfig};
use crate::inspect::cdp::{
    BrowserProcess, CdpClient, CdpEvent, OBSERVER_JS, discover_page_ws_path,
};
use crate::inspect::mapper::ProjectMapper;
use crate::inspect::proxy::{NetworkProfile, ProxyRequestLog, ShaperProxy, send_oob_http};
use crate::inspect::record::{
    ConsoleEntry, ConsoleRecord, CspViolation, FLIGHT_RECORD_SCHEMA_VERSION, FlightRecord,
    InitiatorInfo, LayoutShiftEntry, LcpCandidate, LongTaskEntry, MemoryRecord, MemorySnapshot,
    NetworkProfileRecord, PhasesRecord, RequestSample, ResourceRecord, SoftNavSummary,
    StepPhaseSummary, StreamChunkRecord, SummaryRecord, TimelineEvent, VitalsRecord,
    aggregate_phase, compute_diff, evaluate_budgets,
};
use crate::inspect::report::{
    format_diff_report, format_terminal_report_with_budgets, write_perfetto_trace,
};

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub struct InspectArgs {
    #[command(subcommand)]
    pub command: Option<InspectSubcommand>,

    /// Target URL to inspect
    #[arg(required = true)]
    pub url: Option<String>,

    /// Network shaping profile: fast, fast-4g, slow-3g, high-rtt
    #[arg(long, default_value = "fast")]
    pub network: String,

    /// Override network round-trip latency in milliseconds
    #[arg(long)]
    pub rtt_ms: Option<u64>,

    /// Override download bandwidth in kbps (0 = unthrottled)
    #[arg(long)]
    pub down_kbps: Option<u64>,

    /// Override upload bandwidth in kbps (0 = unthrottled)
    #[arg(long)]
    pub up_kbps: Option<u64>,

    /// CPU throttling slowdown factor (1 = unthrottled, 4 = 4x slower)
    #[arg(long, default_value_t = 1.0)]
    pub cpu: f64,

    /// Viewport dimensions as `WxH`
    #[arg(long, default_value = "1280x800")]
    pub viewport: String,

    /// Explicit path to Chrome, Chromium, Edge, or Brave binary
    #[arg(long)]
    pub chrome: Option<PathBuf>,

    /// Run browser with a visible window instead of headless
    #[arg(long)]
    pub headed: bool,

    /// Deterministic interaction step (repeatable)
    #[arg(long = "do", value_name = "STEP")]
    pub steps: Vec<String>,

    /// Write Perfetto-compatible Chrome trace JSON to this path
    #[arg(long)]
    pub trace: Option<PathBuf>,

    /// Capture PNG filmstrip screenshots into this directory
    #[arg(long)]
    pub filmstrip: Option<PathBuf>,

    /// Enforce `[inspect.budgets]` thresholds and exit with code 2 on violation
    #[arg(long)]
    pub check: bool,

    /// Set or override a budget threshold as `metric=limit` (repeatable; implies `--check`)
    #[arg(long = "budget", value_name = "METRIC=LIMIT")]
    pub budgets: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum InspectSubcommand {
    /// Compare two `kelvac --json inspect` captures
    Diff {
        /// Baseline `FlightRecord` JSON file
        before: PathBuf,
        /// Updated `FlightRecord` JSON file
        after: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum StepAction {
    WaitFcp,
    WaitLcp,
    WaitLoad,
    WaitIdle,
    WaitMs(u64),
    WaitSelector(String),
    Click(String),
    Hover(String),
    Type(String, String),
    Press(String),
    Scroll(f64, f64),
    ScrollTo(String),
    Back,
    Forward,
    Reload,
    Gc,
    Http(String, String),
}

#[derive(Debug, Clone)]
struct StepExecution {
    index: usize,
    raw: String,
    start_ms: f64,
    end_ms: f64,
    paint_ms: Option<f64>,
    from_path: String,
    to_path: String,
}

pub fn run_inspect(config_path: &Path, args: &InspectArgs, opts: RunOptions) -> ExitCode {
    if let Some(InspectSubcommand::Diff { before, after }) = &args.command {
        return run_diff(before, after, opts);
    }

    let Some(url) = args.url.as_deref() else {
        eprintln!("error: missing target URL");
        return ExitCode::FAILURE;
    };

    let checked_budgets = match resolve_checked_budgets(config_path, args) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    match rt.block_on(execute_inspect(
        config_path,
        url,
        args,
        checked_budgets.as_ref(),
    )) {
        Ok(record) => {
            if opts.json {
                match serde_json::to_string_pretty(&record) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("error: failed to serialize FlightRecord: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else if !opts.quiet {
                print!(
                    "{}",
                    format_terminal_report_with_budgets(&record, checked_budgets.as_ref())
                );
            }
            if record.budget_violations.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn read_flight_record(path: &Path) -> Result<FlightRecord, String> {
    let text = fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("failed to parse {}: {err}", path.display()))
}

fn run_diff(before_path: &Path, after_path: &Path, opts: RunOptions) -> ExitCode {
    let (Ok(before), Ok(after)) = (
        read_flight_record(before_path).map_err(|e| eprintln!("error: {e}")),
        read_flight_record(after_path).map_err(|e| eprintln!("error: {e}")),
    ) else {
        return ExitCode::FAILURE;
    };

    let diff = compute_diff(&before, &after);
    if opts.json {
        match serde_json::to_string_pretty(&diff) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("error: failed to serialize diff: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else if !opts.quiet {
        print!("{}", format_diff_report(&diff));
    }
    ExitCode::SUCCESS
}

fn resolve_checked_budgets(
    config_path: &Path,
    args: &InspectArgs,
) -> Result<Option<InspectBudgetsConfig>, String> {
    if !args.check && args.budgets.is_empty() {
        return Ok(None);
    }

    let mut budgets = if config_path.is_file() {
        let cfg = KelvaConfig::load(config_path).map_err(|err| err.to_string())?;
        cfg.inspect.budgets.unwrap_or_default()
    } else if config_path != Path::new("kelva.toml") {
        return Err(format!(
            "failed to read config {}: file not found",
            config_path.display()
        ));
    } else {
        InspectBudgetsConfig::default()
    };

    for spec in &args.budgets {
        budgets.apply_cli_override(spec)?;
    }

    Ok(Some(budgets))
}

async fn execute_inspect(
    config_path: &Path,
    url: &str,
    args: &InspectArgs,
    checked_budgets: Option<&InspectBudgetsConfig>,
) -> Result<FlightRecord, String> {
    let profile = NetworkProfile::from_name(&args.network)?.with_overrides(
        args.rtt_ms,
        args.down_kbps,
        args.up_kbps,
    );
    if !args.cpu.is_finite() || args.cpu <= 0.0 {
        return Err(format!(
            "invalid --cpu rate {}: must be a positive finite number",
            args.cpu
        ));
    }
    let viewport = parse_viewport(&args.viewport)?;
    let parsed_steps: Vec<(String, StepAction)> = args
        .steps
        .iter()
        .map(|raw| parse_step(raw).map(|act| (raw.clone(), act)))
        .collect::<Result<_, _>>()?;

    let mut mapper = ProjectMapper::load_optional(config_path);
    let epoch = Instant::now();
    let proxy = ShaperProxy::start(profile, epoch)
        .await
        .map_err(|err| format!("failed to start local shaper proxy: {err}"))?;

    let browser = BrowserProcess::launch(
        args.chrome.as_deref(),
        proxy.addr().port(),
        viewport,
        args.headed,
    )?;

    let ws_path = discover_page_ws_path(browser.debug_port).await?;
    let cdp = CdpClient::connect(browser.debug_port, &ws_path, epoch).await?;

    // Enable required CDP domains.
    for domain in [
        "Page.enable",
        "Network.enable",
        "Runtime.enable",
        "Performance.enable",
        "Profiler.enable",
        "DOM.enable",
        "CSS.enable",
        "Log.enable",
        "HeapProfiler.enable",
    ] {
        let _ = cdp.call(domain, json!({})).await;
    }

    let _ = cdp
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.0,
                "height": viewport.1,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await;

    if args.cpu > 1.0 {
        let _ = cdp
            .call(
                "Emulation.setCPUThrottlingRate",
                json!({ "rate": args.cpu }),
            )
            .await;
    }

    cdp.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": OBSERVER_JS }),
    )
    .await?;

    let _ = cdp
        .call(
            "Profiler.startPreciseCoverage",
            json!({ "callCount": false, "detailed": true }),
        )
        .await;
    let _ = cdp.call("CSS.startRuleUsageTracking", json!({})).await;

    if args.trace.is_some() {
        let _ = cdp
            .call(
                "Tracing.start",
                json!({
                    "categories": "devtools.timeline,blink.user_timing,loading,v8.execute,disabled-by-default-devtools.timeline",
                    "transferMode": "ReportEvents",
                }),
            )
            .await;
    }

    let nav_start_ms = epoch.elapsed().as_secs_f64() * 1000.0;
    let nav_event_idx = cdp.event_count();
    cdp.call("Page.navigate", json!({ "url": url })).await?;

    let mut memory_snapshots: Vec<MemorySnapshot> = Vec::new();
    let mut step_executions: Vec<StepExecution> = Vec::new();
    let mut filmstrip_idx = 0usize;

    if parsed_steps.is_empty() {
        let _ = cdp
            .wait_for_event(
                "Page.loadEventFired",
                nav_event_idx,
                Duration::from_secs(30),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Some(dir) = &args.filmstrip {
            filmstrip_idx += 1;
            let _ = cdp
                .capture_screenshot(&dir.join(format!("{filmstrip_idx:02}-load.png")))
                .await;
        }
    } else {
        for (idx, (raw, action)) in parsed_steps.iter().enumerate() {
            let start_ms = (epoch.elapsed().as_secs_f64() * 1000.0 - nav_start_ms).max(0.0);
            let from_path = current_browser_path(&cdp).await;
            let paint_ms =
                execute_step(&cdp, action, &mut memory_snapshots, epoch, nav_start_ms).await?;
            let end_ms = (epoch.elapsed().as_secs_f64() * 1000.0 - nav_start_ms).max(start_ms);
            let to_path = current_browser_path(&cdp).await;

            if let Some(dir) = &args.filmstrip {
                filmstrip_idx += 1;
                let slug = sanitize_filename(raw);
                let _ = cdp
                    .capture_screenshot(&dir.join(format!("{filmstrip_idx:02}-{slug}.png")))
                    .await;
            }

            step_executions.push(StepExecution {
                index: idx,
                raw: raw.clone(),
                start_ms,
                end_ms,
                paint_ms,
                from_path,
                to_path,
            });
        }
    }

    let final_ts_ms = (epoch.elapsed().as_secs_f64() * 1000.0 - nav_start_ms).max(0.0);
    let final_mem = cdp.capture_memory_snapshot(final_ts_ms, "end").await.ok();
    if let Some(ref snap) = final_mem {
        memory_snapshots.push(snap.clone());
    }

    let js_coverage = collect_js_coverage(&cdp).await;
    let css_coverage = collect_css_coverage(&cdp).await;
    let observer_val = cdp
        .eval_json("window.__kelvacInspect ? window.__kelvacInspect.collect() : null")
        .await
        .unwrap_or(Value::Null);
    let script_sources = collect_long_task_script_sources(&cdp, &observer_val).await;

    let mut trace_events = Vec::new();
    if let Some(trace_path) = &args.trace {
        let trace_event_idx = cdp.event_count();
        let _ = cdp.call("Tracing.end", json!({})).await;
        let _ = cdp
            .wait_for_event(
                "Tracing.tracingComplete",
                trace_event_idx,
                Duration::from_secs(10),
            )
            .await;
        let events = cdp.snapshot_events();
        for ev in &events {
            if ev.method == "Tracing.dataCollected"
                && let Some(arr) = ev.params.get("value").and_then(Value::as_array)
            {
                trace_events.extend(arr.iter().cloned());
            }
        }
        write_perfetto_trace(trace_path, &trace_events)?;
    }

    let cdp_events = cdp.snapshot_events();
    let proxy_logs = proxy.snapshot_logs();
    let proxy_origin_hits = proxy.origin_hits();

    // Register public [data-kv-mount] attributes observed in the DOM.
    if let Some(mounts) = observer_val.get("mount_attrs").and_then(Value::as_array) {
        let strs: Vec<String> = mounts
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        mapper.register_mount_attrs(&strs);
    }

    let mut record = build_flight_record(
        url,
        profile,
        args,
        viewport,
        nav_start_ms,
        &mapper,
        &observer_val,
        &cdp_events,
        &trace_events,
        &script_sources,
        &proxy_logs,
        &proxy_origin_hits,
        &js_coverage,
        &css_coverage,
        &step_executions,
        memory_snapshots,
        final_mem,
    );

    if let Some(budgets) = checked_budgets {
        record.budget_violations = evaluate_budgets(&record, budgets);
    }

    proxy.shutdown();
    drop(browser);
    Ok(record)
}

async fn execute_step(
    cdp: &CdpClient,
    action: &StepAction,
    memory_snapshots: &mut Vec<MemorySnapshot>,
    epoch: Instant,
    nav_start_ms: f64,
) -> Result<Option<f64>, String> {
    match action {
        StepAction::WaitFcp => {
            wait_for_js_truthy(
                cdp,
                "Boolean(window.__kelvacInspect && window.__kelvacInspect.collect().fcp_ms !== null)",
                Duration::from_secs(30),
            )
            .await?;
            Ok(None)
        }
        StepAction::WaitLcp => {
            wait_for_js_truthy(
                cdp,
                "Boolean(window.__kelvacInspect && window.__kelvacInspect.collect().lcp_candidates.length > 0)",
                Duration::from_secs(30),
            )
            .await?;
            Ok(None)
        }
        StepAction::WaitLoad => {
            let load_event_idx = cdp.event_count();
            let loaded = cdp
                .eval_json("document.readyState === 'complete'")
                .await
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !loaded {
                let _ = cdp
                    .wait_for_event(
                        "Page.loadEventFired",
                        load_event_idx,
                        Duration::from_secs(30),
                    )
                    .await;
            }
            Ok(None)
        }
        StepAction::WaitIdle => {
            let _ = cdp
                .eval_json("new Promise(r => (window.requestIdleCallback ? requestIdleCallback(() => r(true), { timeout: 1500 }) : setTimeout(() => r(true), 250)))")
                .await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok(None)
        }
        StepAction::WaitMs(ms) => {
            tokio::time::sleep(Duration::from_millis(*ms)).await;
            Ok(None)
        }
        StepAction::WaitSelector(sel) => {
            let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_owned());
            let expr = format!("Boolean(document.querySelector({sel_json}))");
            wait_for_js_truthy(cdp, &expr, Duration::from_secs(30)).await?;
            Ok(None)
        }
        StepAction::Click(sel) => {
            let (x, y) = resolve_element_center(cdp, sel).await?;
            let before = epoch.elapsed().as_secs_f64() * 1000.0;
            click_at(cdp, x, y).await?;
            wait_next_paint(cdp).await;
            let after = epoch.elapsed().as_secs_f64() * 1000.0;
            Ok(Some((after - before).max(0.0)))
        }
        StepAction::Hover(sel) => {
            let (x, y) = resolve_element_center(cdp, sel).await?;
            dispatch_mouse(cdp, "mouseMoved", x, y, "none", 0).await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(None)
        }
        StepAction::Type(sel, text) => {
            let (x, y) = resolve_element_center(cdp, sel).await?;
            click_at(cdp, x, y).await?;
            cdp.call("Input.insertText", json!({ "text": text }))
                .await?;
            Ok(None)
        }
        StepAction::Press(key) => {
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({ "type": "keyDown", "key": key }),
            )
            .await?;
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({ "type": "keyUp", "key": key }),
            )
            .await?;
            Ok(None)
        }
        StepAction::Scroll(x, y) => {
            let before = epoch.elapsed().as_secs_f64() * 1000.0;
            cdp.eval_json(&format!("window.scrollTo({x}, {y}); true"))
                .await?;
            wait_next_paint(cdp).await;
            let after = epoch.elapsed().as_secs_f64() * 1000.0;
            Ok(Some((after - before).max(0.0)))
        }
        StepAction::ScrollTo(sel) => {
            let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_owned());
            let before = epoch.elapsed().as_secs_f64() * 1000.0;
            let ok = cdp
                .eval_json(&format!(
                    "(() => {{ const el = document.querySelector({sel_json}); if (!el) return false; el.scrollIntoView({{ behavior: 'instant', block: 'center' }}); return true; }})()"
                ))
                .await?
                .as_bool()
                .unwrap_or(false);
            if !ok {
                return Err(format!("scroll-to selector not found: {sel}"));
            }
            wait_next_paint(cdp).await;
            let after = epoch.elapsed().as_secs_f64() * 1000.0;
            Ok(Some((after - before).max(0.0)))
        }
        StepAction::Back => {
            cdp.eval_json("history.back(); true").await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok(None)
        }
        StepAction::Forward => {
            cdp.eval_json("history.forward(); true").await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok(None)
        }
        StepAction::Reload => {
            let reload_event_idx = cdp.event_count();
            cdp.call("Page.reload", json!({})).await?;
            let _ = cdp
                .wait_for_event(
                    "Page.loadEventFired",
                    reload_event_idx,
                    Duration::from_secs(30),
                )
                .await;
            Ok(None)
        }
        StepAction::Gc => {
            cdp.call("HeapProfiler.collectGarbage", json!({})).await?;
            let ts = (epoch.elapsed().as_secs_f64() * 1000.0 - nav_start_ms).max(0.0);
            if let Ok(snap) = cdp.capture_memory_snapshot(ts, "gc").await {
                memory_snapshots.push(snap);
            }
            Ok(None)
        }
        StepAction::Http(method, target_url) => {
            let status = send_oob_http(method, target_url).await?;
            if status >= 500 {
                return Err(format!(
                    "out-of-band http {method} {target_url} returned HTTP {status}"
                ));
            }
            Ok(None)
        }
    }
}

async fn wait_for_js_truthy(cdp: &CdpClient, expr: &str, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(val) = cdp.eval_json(expr).await
            && val.as_bool() == Some(true)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for condition: {expr}"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn resolve_element_center(cdp: &CdpClient, sel: &str) -> Result<(f64, f64), String> {
    let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_owned());
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel_json}); if (!el) return null; el.scrollIntoView({{ behavior: 'instant', block: 'center' }}); const r = el.getBoundingClientRect(); return {{ x: r.left + r.width / 2, y: r.top + r.height / 2 }}; }})()"
    );
    let val = cdp.eval_json(&expr).await?;
    let x = val.get("x").and_then(Value::as_f64);
    let y = val.get("y").and_then(Value::as_f64);
    match (x, y) {
        (Some(cx), Some(cy)) => Ok((cx, cy)),
        _ => Err(format!("selector not found: {sel}")),
    }
}

async fn click_at(cdp: &CdpClient, x: f64, y: f64) -> Result<(), String> {
    dispatch_mouse(cdp, "mouseMoved", x, y, "none", 0).await?;
    dispatch_mouse(cdp, "mousePressed", x, y, "left", 1).await?;
    dispatch_mouse(cdp, "mouseReleased", x, y, "left", 1).await
}

async fn wait_next_paint(cdp: &CdpClient) {
    let _ = cdp
        .eval_json("window.__kelvacInspect ? window.__kelvacInspect.nextPaint() : null")
        .await;
}

async fn dispatch_mouse(
    cdp: &CdpClient,
    event_type: &str,
    x: f64,
    y: f64,
    button: &str,
    click_count: u32,
) -> Result<(), String> {
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({
            "type": event_type,
            "x": x,
            "y": y,
            "button": button,
            "clickCount": click_count,
        }),
    )
    .await?;
    Ok(())
}

async fn current_browser_path(cdp: &CdpClient) -> String {
    cdp.eval_json("location.pathname + location.search")
        .await
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

async fn collect_js_coverage(cdp: &CdpClient) -> HashMap<String, (u64, u64)> {
    let mut map = HashMap::new();
    let Ok(res) = cdp.call("Profiler.takePreciseCoverage", json!({})).await else {
        return map;
    };
    let Some(scripts) = res.get("result").and_then(Value::as_array) else {
        return map;
    };
    for script in scripts {
        let Some(url) = script.get("url").and_then(Value::as_str) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        let mut total_end = 0u64;
        let mut used_ranges: Vec<(u64, u64)> = Vec::new();
        if let Some(funcs) = script.get("functions").and_then(Value::as_array) {
            for func in funcs {
                if let Some(ranges) = func.get("ranges").and_then(Value::as_array) {
                    for range in ranges {
                        let start = range
                            .get("startOffset")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let end = range.get("endOffset").and_then(Value::as_u64).unwrap_or(0);
                        let count = range.get("count").and_then(Value::as_u64).unwrap_or(0);
                        if end > total_end {
                            total_end = end;
                        }
                        if count > 0 && end > start {
                            used_ranges.push((start, end));
                        }
                    }
                }
            }
        }
        let used = merge_range_bytes(&mut used_ranges);
        map.insert(url.to_owned(), (used, total_end));
    }
    map
}

async fn collect_css_coverage(cdp: &CdpClient) -> HashMap<String, (u64, u64)> {
    let mut map: HashMap<String, (u64, u64)> = HashMap::new();
    let Ok(res) = cdp.call("CSS.stopRuleUsageTracking", json!({})).await else {
        return map;
    };
    let Some(rules) = res.get("ruleUsage").and_then(Value::as_array) else {
        return map;
    };
    for rule in rules {
        let Some(id) = rule.get("styleSheetId").and_then(Value::as_str) else {
            continue;
        };
        let start = rule
            .get("startOffset")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as u64;
        let end = rule.get("endOffset").and_then(Value::as_f64).unwrap_or(0.0) as u64;
        let used = rule.get("used").and_then(Value::as_bool).unwrap_or(false);
        let len = end.saturating_sub(start);
        let entry = map.entry(id.to_owned()).or_insert((0, 0));
        entry.1 = entry.1.saturating_add(len);
        if used {
            entry.0 = entry.0.saturating_add(len);
        }
    }
    map
}

#[derive(Debug, Clone)]
struct ParsedScriptSource {
    start_line: u32,
    start_column: u32,
    source: String,
}

async fn collect_long_task_script_sources(
    cdp: &CdpClient,
    observer: &Value,
) -> HashMap<String, Vec<ParsedScriptSource>> {
    let mut needed_urls: Vec<String> = Vec::new();
    if let Some(tasks) = observer.get("long_tasks").and_then(Value::as_array) {
        for task in tasks {
            if task.get("char_pos").and_then(Value::as_u64).is_some()
                && let Some(u) = task.get("script_url").and_then(Value::as_str)
                && !u.is_empty()
                && !needed_urls.iter().any(|existing| existing == u)
            {
                needed_urls.push(u.to_owned());
            }
        }
    }
    if needed_urls.is_empty() {
        return HashMap::new();
    }

    let before_idx = cdp.event_count();
    if cdp.call("Debugger.enable", json!({})).await.is_err() {
        return HashMap::new();
    }

    let events = cdp.snapshot_events();
    let mut candidates: Vec<(String, String, u32, u32)> = Vec::new();
    for ev in events.iter().skip(before_idx) {
        if ev.method == "Debugger.scriptParsed"
            && let (Some(script_id), Some(url)) = (
                ev.params.get("scriptId").and_then(Value::as_str),
                ev.params.get("url").and_then(Value::as_str),
            )
            && needed_urls.iter().any(|u| u == url)
        {
            let Ok(start_line) = u32::try_from(
                ev.params
                    .get("startLine")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            ) else {
                continue;
            };
            let Ok(start_col) = u32::try_from(
                ev.params
                    .get("startColumn")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            ) else {
                continue;
            };
            candidates.push((script_id.to_owned(), url.to_owned(), start_line, start_col));
        }
    }

    let mut out: HashMap<String, Vec<ParsedScriptSource>> = HashMap::new();
    for (script_id, url, start_line, start_column) in candidates {
        if let Ok(res) = cdp
            .call("Debugger.getScriptSource", json!({ "scriptId": script_id }))
            .await
            && let Some(src) = res.get("scriptSource").and_then(Value::as_str)
        {
            out.entry(url).or_default().push(ParsedScriptSource {
                start_line,
                start_column,
                source: src.to_owned(),
            });
        }
    }

    let _ = cdp.call("Debugger.disable", json!({})).await;
    out
}

fn char_pos_to_line_col(script: &ParsedScriptSource, utf16_char_pos: u64) -> Option<(u32, u32)> {
    let mut remaining_u16 = utf16_char_pos;
    let mut line_offset = 0u32;
    let mut col_u16_since_line = 0u32;

    for ch in script.source.chars() {
        if remaining_u16 == 0 {
            let line = script.start_line.checked_add(line_offset)?.checked_add(1)?;
            let col = if line_offset == 0 {
                script
                    .start_column
                    .checked_add(col_u16_since_line)?
                    .checked_add(1)?
            } else {
                col_u16_since_line.checked_add(1)?
            };
            return Some((line, col));
        }
        let w = ch.len_utf16() as u64;
        if remaining_u16 < w {
            return None;
        }
        remaining_u16 -= w;
        if ch == '\n' {
            line_offset = line_offset.checked_add(1)?;
            col_u16_since_line = 0;
        } else {
            col_u16_since_line = col_u16_since_line.checked_add(w as u32)?;
        }
    }

    if remaining_u16 == 0 {
        let line = script.start_line.checked_add(line_offset)?.checked_add(1)?;
        let col = if line_offset == 0 {
            script
                .start_column
                .checked_add(col_u16_since_line)?
                .checked_add(1)?
        } else {
            col_u16_since_line.checked_add(1)?
        };
        Some((line, col))
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct TraceCallAttribution {
    start_ms: Option<f64>,
    duration_ms: f64,
    script_url: Option<String>,
    function_name: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
}

fn extract_trace_call_attributions(trace_events: &[Value]) -> Vec<TraceCallAttribution> {
    if trace_events.is_empty() {
        return Vec::new();
    }

    let origin_ts_us = trace_events
        .iter()
        .filter(|ev| ev.get("name").and_then(Value::as_str) == Some("navigationStart"))
        .filter_map(|ev| ev.get("ts").and_then(Value::as_f64))
        .min_by(f64::total_cmp)
        .or_else(|| {
            trace_events
                .iter()
                .filter_map(|ev| ev.get("ts").and_then(Value::as_f64))
                .filter(|&ts| ts > 0.0)
                .min_by(f64::total_cmp)
        });

    let mut out = Vec::new();
    for ev in trace_events {
        let Some(name) = ev.get("name").and_then(Value::as_str) else {
            continue;
        };
        match name {
            "FunctionCall" | "EvaluateScript" => {
                let Some(data) = ev.get("args").and_then(|a| a.get("data")) else {
                    continue;
                };
                let url = data
                    .get("url")
                    .or_else(|| data.get("scriptName"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let fn_name = data
                    .get("functionName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if url.is_none() && fn_name.is_none() {
                    continue;
                }
                let line = data
                    .get("lineNumber")
                    .and_then(Value::as_u64)
                    .filter(|&l| l > 0)
                    .map(|l| l as u32);
                let column = data
                    .get("columnNumber")
                    .and_then(Value::as_u64)
                    .filter(|&c| c > 0)
                    .map(|c| c as u32);
                let start_ms = match (ev.get("ts").and_then(Value::as_f64), origin_ts_us) {
                    (Some(ts), Some(orig)) if ts >= orig => Some((ts - orig) / 1000.0),
                    _ => None,
                };
                let duration_ms = ev
                    .get("dur")
                    .and_then(Value::as_f64)
                    .map_or(0.0, |d| (d / 1000.0).max(0.0));
                out.push(TraceCallAttribution {
                    start_ms,
                    duration_ms,
                    script_url: url,
                    function_name: fn_name,
                    line,
                    column,
                });
            }
            "ProfileChunk" | "CpuProfile" => {
                let cpu_profile = ev.get("args").and_then(|a| a.get("data")).and_then(|d| {
                    d.get("cpuProfile")
                        .or_else(|| (name == "CpuProfile").then_some(d))
                });
                let Some(nodes) = cpu_profile
                    .and_then(|p| p.get("nodes"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                for node in nodes {
                    let Some(cf) = node.get("callFrame") else {
                        continue;
                    };
                    let url = cf
                        .get("url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let fn_name = cf
                        .get("functionName")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            !s.is_empty()
                                && *s != "(root)"
                                && *s != "(idle)"
                                && *s != "(program)"
                                && *s != "(garbage collector)"
                        })
                        .map(str::to_owned);
                    if url.is_none() && fn_name.is_none() {
                        continue;
                    }
                    // CDP CallFrame lineNumber / columnNumber are 0-based (-1 when unavailable).
                    let line = cf
                        .get("lineNumber")
                        .and_then(Value::as_i64)
                        .and_then(|l| u32::try_from(l).ok())
                        .and_then(|l| l.checked_add(1));
                    let column = cf
                        .get("columnNumber")
                        .and_then(Value::as_i64)
                        .and_then(|c| u32::try_from(c).ok())
                        .and_then(|c| c.checked_add(1));
                    out.push(TraceCallAttribution {
                        start_ms: None,
                        duration_ms: 0.0,
                        script_url: url,
                        function_name: fn_name,
                        line,
                        column,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_observer_long_tasks(
    observer: &Value,
    script_sources: &HashMap<String, Vec<ParsedScriptSource>>,
    trace_events: &[Value],
) -> Vec<LongTaskEntry> {
    let Some(arr) = observer.get("long_tasks").and_then(Value::as_array) else {
        return Vec::new();
    };
    let trace_calls = extract_trace_call_attributions(trace_events);

    arr.iter()
        .map(|t| {
            let ts_ms = t.get("ts_ms").and_then(Value::as_f64).unwrap_or(0.0);
            let duration_ms = t.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0);
            let blocking_ms = t.get("blocking_ms").and_then(Value::as_f64).unwrap_or(0.0);

            let mut script_url = t
                .get("script_url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut function_name = t
                .get("function_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    t.get("invoker")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
            let mut line = t
                .get("line")
                .and_then(Value::as_u64)
                .filter(|&l| l > 0)
                .map(|l| l as u32);
            let mut column = t
                .get("column")
                .and_then(Value::as_u64)
                .filter(|&c| c > 0)
                .map(|c| c as u32);

            if (line.is_none() || column.is_none())
                && let (Some(url), Some(char_pos)) = (
                    script_url.as_deref(),
                    t.get("char_pos").and_then(Value::as_u64),
                )
                && let Some(scripts) = script_sources.get(url)
            {
                for script in scripts {
                    if let Some((l, c)) = char_pos_to_line_col(script, char_pos) {
                        line = Some(l);
                        column = Some(c);
                        break;
                    }
                }
            }

            if (script_url.is_none()
                || function_name.is_none()
                || line.is_none()
                || column.is_none())
                && !trace_calls.is_empty()
            {
                let end_ms = ts_ms + duration_ms;
                let best_trace = trace_calls
                    .iter()
                    .filter(|tc| {
                        let url_ok = match (&script_url, &tc.script_url) {
                            (Some(want), Some(have)) => want == have,
                            _ => true,
                        };
                        let fn_ok = match (&function_name, &tc.function_name) {
                            (Some(want), Some(have)) => want == have,
                            _ => true,
                        };
                        let time_ok = match tc.start_ms {
                            Some(st) => {
                                let tc_end = st + tc.duration_ms;
                                st <= end_ms + 25.0 && tc_end >= ts_ms - 25.0
                            }
                            None => {
                                matches!((&script_url, &tc.script_url), (Some(w), Some(h)) if w == h)
                                    || matches!(
                                        (&function_name, &tc.function_name),
                                        (Some(w), Some(h)) if w == h
                                    )
                            }
                        };
                        url_ok && fn_ok && time_ok
                    })
                    .max_by(|a, b| {
                        let a_fn_exact = matches!(
                            (&function_name, &a.function_name),
                            (Some(want), Some(have)) if want == have
                        );
                        let b_fn_exact = matches!(
                            (&function_name, &b.function_name),
                            (Some(want), Some(have)) if want == have
                        );
                        let a_timed = a.start_ms.is_some();
                        let b_timed = b.start_ms.is_some();
                        a_fn_exact
                            .cmp(&b_fn_exact)
                            .then_with(|| a_timed.cmp(&b_timed))
                            .then_with(|| a.duration_ms.total_cmp(&b.duration_ms))
                    });

                if let Some(tc) = best_trace {
                    if script_url.is_none() {
                        script_url.clone_from(&tc.script_url);
                    }
                    if function_name.is_none() {
                        function_name.clone_from(&tc.function_name);
                    }
                    if line.is_none() {
                        line = tc.line;
                    }
                    if column.is_none() {
                        column = tc.column;
                    }
                }
            }

            LongTaskEntry {
                ts_ms,
                duration_ms,
                blocking_ms,
                script_url,
                function_name,
                line,
                column,
            }
        })
        .collect()
}

fn merge_range_bytes(ranges: &mut [(u64, u64)]) -> u64 {
    if ranges.is_empty() {
        return 0;
    }
    ranges.sort_unstable_by_key(|&(s, _)| s);
    let mut total = 0u64;
    let mut cur_start = ranges[0].0;
    let mut cur_end = ranges[0].1;
    for &(s, e) in &ranges[1..] {
        if s <= cur_end {
            cur_end = cur_end.max(e);
        } else {
            total = total.saturating_add(cur_end.saturating_sub(cur_start));
            cur_start = s;
            cur_end = e;
        }
    }
    total.saturating_add(cur_end.saturating_sub(cur_start))
}

#[derive(Debug, Default)]
struct CdpReqTrack {
    url: String,
    method: String,
    resource_type: String,
    ts_ms: f64,
    status: Option<u16>,
    content_encoding: Option<String>,
    cache_control: Option<String>,
    content_type: Option<String>,
    priority: Option<String>,
    cache_source: String,
    wire_bytes: u64,
    initiator: Option<InitiatorInfo>,
}

#[allow(clippy::too_many_arguments)]
fn build_flight_record(
    url: &str,
    profile: NetworkProfile,
    args: &InspectArgs,
    viewport: (u32, u32),
    nav_start_ms: f64,
    mapper: &ProjectMapper,
    observer: &Value,
    cdp_events: &[CdpEvent],
    trace_events: &[Value],
    script_sources: &HashMap<String, Vec<ParsedScriptSource>>,
    proxy_logs: &[ProxyRequestLog],
    proxy_origin_hits: &BTreeMap<String, u32>,
    js_coverage: &HashMap<String, (u64, u64)>,
    css_coverage_by_id: &HashMap<String, (u64, u64)>,
    step_executions: &[StepExecution],
    memory_snapshots: Vec<MemorySnapshot>,
    final_mem: Option<MemorySnapshot>,
) -> FlightRecord {
    // Map CSS stylesheet IDs to URLs from CSS.styleSheetAdded events.
    let mut css_url_coverage: HashMap<String, (u64, u64)> = HashMap::new();
    for ev in cdp_events {
        if ev.method == "CSS.styleSheetAdded"
            && let Some(header) = ev.params.get("header")
            && let (Some(id), Some(src)) = (
                header.get("styleSheetId").and_then(Value::as_str),
                header.get("sourceURL").and_then(Value::as_str),
            )
            && let Some(&cov) = css_coverage_by_id.get(id)
        {
            css_url_coverage.insert(src.to_owned(), cov);
        }
    }

    // Reconstruct per-request CDP network lifecycle.
    let mut cdp_reqs: HashMap<String, CdpReqTrack> = HashMap::new();
    let mut req_order: Vec<String> = Vec::new();
    let mut console = ConsoleRecord::default();

    for ev in cdp_events {
        let rel_ms = (ev.ts_ms - nav_start_ms).max(0.0);
        match ev.method.as_str() {
            "Network.requestWillBeSent" => {
                let Some(req_id) = ev.params.get("requestId").and_then(Value::as_str) else {
                    continue;
                };
                let req = ev.params.get("request");
                let req_url = req
                    .and_then(|r| r.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if req_url.starts_with("data:") || req_url == "about:blank" {
                    continue;
                }
                let method = req
                    .and_then(|r| r.get("method"))
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_owned();
                let resource_type = ev
                    .params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_owned();
                let priority = req
                    .and_then(|r| r.get("initialPriority"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let initiator = ev.params.get("initiator").and_then(parse_cdp_initiator);

                if !cdp_reqs.contains_key(req_id) {
                    req_order.push(req_id.to_owned());
                }
                cdp_reqs.insert(
                    req_id.to_owned(),
                    CdpReqTrack {
                        url: req_url,
                        method,
                        resource_type,
                        ts_ms: rel_ms,
                        priority,
                        cache_source: "origin".to_owned(),
                        initiator,
                        ..CdpReqTrack::default()
                    },
                );
            }
            "Network.requestServedFromCache" => {
                if let Some(req_id) = ev.params.get("requestId").and_then(Value::as_str)
                    && let Some(track) = cdp_reqs.get_mut(req_id)
                {
                    "memory-cache".clone_into(&mut track.cache_source);
                }
            }
            "Network.responseReceived" => {
                if let Some(req_id) = ev.params.get("requestId").and_then(Value::as_str)
                    && let Some(track) = cdp_reqs.get_mut(req_id)
                    && let Some(resp) = ev.params.get("response")
                {
                    track.status = resp.get("status").and_then(Value::as_u64).map(|s| s as u16);
                    if resp.get("fromServiceWorker").and_then(Value::as_bool) == Some(true) {
                        "service-worker".clone_into(&mut track.cache_source);
                    } else if resp.get("fromPrefetchCache").and_then(Value::as_bool) == Some(true) {
                        "prefetch-cache".clone_into(&mut track.cache_source);
                    } else if resp.get("fromDiskCache").and_then(Value::as_bool) == Some(true) {
                        "disk-cache".clone_into(&mut track.cache_source);
                    }
                    if let Some(headers) = resp.get("headers").and_then(Value::as_object) {
                        track.content_encoding = get_header_ci(headers, "content-encoding");
                        track.cache_control = get_header_ci(headers, "cache-control");
                        track.content_type = get_header_ci(headers, "content-type");
                    }
                }
            }
            "Network.loadingFinished" => {
                if let Some(req_id) = ev.params.get("requestId").and_then(Value::as_str)
                    && let Some(track) = cdp_reqs.get_mut(req_id)
                    && let Some(len) = ev.params.get("encodedDataLength").and_then(Value::as_f64)
                {
                    track.wire_bytes = len.max(0.0) as u64;
                }
            }
            "Log.entryAdded" => {
                if let Some(entry) = ev.params.get("entry") {
                    let level = entry
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("info")
                        .to_owned();
                    let text = entry
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let item = ConsoleEntry {
                        ts_ms: rel_ms,
                        level: level.clone(),
                        text,
                        url: entry.get("url").and_then(Value::as_str).map(str::to_owned),
                        line: entry
                            .get("lineNumber")
                            .and_then(Value::as_u64)
                            .map(|l| l as u32),
                    };
                    if level == "error" {
                        console.errors.push(item);
                    } else if level == "warning" {
                        console.warnings.push(item);
                    }
                }
            }
            "Runtime.exceptionThrown" => {
                if let Some(details) = ev.params.get("exceptionDetails") {
                    let text = details
                        .get("exception")
                        .and_then(|e| e.get("description"))
                        .and_then(Value::as_str)
                        .or_else(|| details.get("text").and_then(Value::as_str))
                        .unwrap_or("uncaught exception")
                        .to_owned();
                    console.errors.push(ConsoleEntry {
                        ts_ms: rel_ms,
                        level: "error".to_owned(),
                        text,
                        url: details
                            .get("url")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        line: details
                            .get("lineNumber")
                            .and_then(Value::as_u64)
                            .map(|l| l as u32),
                    });
                }
            }
            _ => {}
        }
    }

    // Parse observer telemetry.
    if let Some(csps) = observer.get("csp_violations").and_then(Value::as_array) {
        for c in csps {
            console.csp_violations.push(CspViolation {
                ts_ms: c.get("ts_ms").and_then(Value::as_f64).unwrap_or(0.0),
                violated_directive: c
                    .get("violated_directive")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                blocked_uri: c
                    .get("blocked_uri")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                source_file: c
                    .get("source_file")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                line: c.get("line").and_then(Value::as_u64).map(|l| l as u32),
            });
        }
    }

    let lcp_candidates: Vec<LcpCandidate> = observer
        .get("lcp_candidates")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .map(|c| LcpCandidate {
                    ts_ms: c.get("ts_ms").and_then(Value::as_f64).unwrap_or(0.0),
                    selector: c.get("selector").and_then(Value::as_str).map(str::to_owned),
                    size: c.get("size").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect()
        });

    let layout_shifts: Vec<LayoutShiftEntry> = observer
        .get("layout_shifts")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .map(|s| LayoutShiftEntry {
                    ts_ms: s.get("ts_ms").and_then(Value::as_f64).unwrap_or(0.0),
                    value: s.get("value").and_then(Value::as_f64).unwrap_or(0.0),
                    had_recent_input: s
                        .get("had_recent_input")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    selectors: s
                        .get("selectors")
                        .and_then(Value::as_array)
                        .map_or_default(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        }),
                    shift_px: s.get("shift_px").and_then(Value::as_f64),
                    after_slot: s
                        .get("after_slot")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect()
        });

    let long_tasks = parse_observer_long_tasks(observer, script_sources, trace_events);

    let cls: f64 = layout_shifts
        .iter()
        .filter(|s| !s.had_recent_input)
        .map(|s| s.value)
        .sum();
    let tbt_ms: f64 = long_tasks.iter().map(|t| t.blocking_ms).sum();
    let inp_ms = observer
        .get("event_timings")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .filter_map(|e| e.get("duration_ms").and_then(Value::as_f64))
                .max_by(f64::total_cmp)
        });

    let normalized_url = normalize_inspect_url(url);
    let doc_proxy = proxy_logs
        .iter()
        .find(|p| p.url == url || p.url == normalized_url);
    let ttfb_ms = observer
        .get("ttfb_ms")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .or_else(|| doc_proxy.and_then(|p| p.ttfb_ms.map(|t| (t - nav_start_ms).max(0.0))));

    let vitals = VitalsRecord {
        ttfb_ms,
        fp_ms: observer.get("fp_ms").and_then(Value::as_f64),
        fcp_ms: observer.get("fcp_ms").and_then(Value::as_f64),
        lcp_ms: lcp_candidates.last().map(|c| c.ts_ms),
        lcp_selector: lcp_candidates.last().and_then(|c| c.selector.clone()),
        lcp_candidates,
        cls,
        layout_shifts,
        tbt_ms,
        long_tasks,
        inp_ms,
        dom_content_loaded_ms: observer
            .get("dom_content_loaded_ms")
            .and_then(Value::as_f64),
        load_ms: observer.get("load_ms").and_then(Value::as_f64),
    };

    // Index proxy logs by URL for enriching CDP records.
    let mut proxy_by_url: HashMap<&str, VecDeque<&ProxyRequestLog>> = HashMap::new();
    for log in proxy_logs {
        proxy_by_url.entry(&log.url).or_default().push_back(log);
    }

    let slot_swaps: Vec<(f64, String)> = observer
        .get("slot_swaps")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|s| {
                    Some((
                        s.get("ts_ms")?.as_f64()?,
                        s.get("slot")?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        });

    // Aggregate per-URL ResourceRecords and per-request RequestSamples.
    let mut resources_by_url: BTreeMap<String, ResourceRecord> = BTreeMap::new();
    let mut samples: Vec<RequestSample> = Vec::new();
    let mut timeline: Vec<TimelineEvent> = Vec::new();

    for req_id in &req_order {
        let Some(track) = cdp_reqs.get(req_id) else {
            continue;
        };
        let is_origin = track.cache_source == "origin";
        let path_no_query = url_path(&track.url).split('?').next().unwrap_or("");
        let is_js = track.resource_type.eq_ignore_ascii_case("Script")
            || Path::new(path_no_query).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs")
            });

        let proxy_match = if is_origin {
            proxy_by_url
                .get_mut(track.url.as_str())
                .and_then(VecDeque::pop_front)
        } else {
            proxy_by_url
                .get(track.url.as_str())
                .and_then(VecDeque::front)
                .copied()
        };
        let wire_bytes = if is_origin {
            proxy_match.map_or(track.wire_bytes, |p| {
                if p.wire_bytes > 0 {
                    p.wire_bytes
                } else {
                    track.wire_bytes
                }
            })
        } else {
            0
        };
        let raw_bytes = js_coverage
            .get(&track.url)
            .map(|(_, total)| *total)
            .or_else(|| css_url_coverage.get(&track.url).map(|(_, total)| *total))
            .unwrap_or(wire_bytes);

        let js_cov = js_coverage.get(&track.url).copied();
        let css_cov = css_url_coverage.get(&track.url).copied();
        let kelva = mapper.attribute_url(&track.url);

        samples.push(RequestSample {
            ts_ms: track.ts_ms,
            url: track.url.clone(),
            is_origin,
            is_js,
            wire_bytes,
            raw_bytes,
            js_used_bytes: js_cov.map(|(u, _)| u),
            js_total_bytes: js_cov.map(|(_, t)| t),
        });

        let status_str = track
            .status
            .or_else(|| proxy_match.and_then(|p| p.status))
            .map_or_else(|| "pending".to_owned(), |s| s.to_string());
        let enc_str = track
            .content_encoding
            .as_deref()
            .or_else(|| proxy_match.and_then(|p| p.content_encoding.as_deref()))
            .unwrap_or("identity");
        let detail = if is_origin {
            format!("-> {status_str} ({wire_bytes} B wire, {enc_str})")
        } else {
            format!("-> {status_str} ({})", track.cache_source)
        };
        timeline.push(TimelineEvent {
            ts_ms: track.ts_ms,
            kind: "request".to_owned(),
            label: format!("{} {}", track.method, url_path(&track.url)),
            detail: Some(detail),
            initiator: track.initiator.clone(),
            kelva: kelva.clone(),
        });

        let entry = resources_by_url
            .entry(track.url.clone())
            .or_insert_with(|| {
                let chunks = proxy_match.map_or_default(|p| {
                    p.chunks
                        .iter()
                        .map(|c| {
                            let c_ms = (c.ts_ms - nav_start_ms).max(0.0);
                            let swapped_slot = slot_swaps
                                .iter()
                                .find(|(st, _)| (*st - c_ms).abs() <= 80.0)
                                .map(|(_, id)| id.clone());
                            StreamChunkRecord {
                                index: c.index,
                                ts_ms: c_ms,
                                wire_bytes: c.wire_bytes,
                                raw_bytes: c.wire_bytes,
                                swapped_slot,
                            }
                        })
                        .collect()
                });

                ResourceRecord {
                    url: track.url.clone(),
                    path: url_path(&track.url).to_owned(),
                    method: track.method.clone(),
                    resource_type: track.resource_type.clone(),
                    status: track.status.or_else(|| proxy_match.and_then(|p| p.status)),
                    content_encoding: track
                        .content_encoding
                        .clone()
                        .or_else(|| proxy_match.and_then(|p| p.content_encoding.clone())),
                    cache_control: track
                        .cache_control
                        .clone()
                        .or_else(|| proxy_match.and_then(|p| p.cache_control.clone())),
                    content_type: track
                        .content_type
                        .clone()
                        .or_else(|| proxy_match.and_then(|p| p.content_type.clone())),
                    origin_hits: 0,
                    cache_hits: 0,
                    wire_bytes: 0,
                    raw_bytes,
                    cache_sources: Vec::new(),
                    priority: track.priority.clone(),
                    first_ts_ms: Some(track.ts_ms),
                    js_used_bytes: js_cov.map(|(u, _)| u),
                    js_total_bytes: js_cov.map(|(_, t)| t),
                    css_used_bytes: css_cov.map(|(u, _)| u),
                    css_total_bytes: css_cov.map(|(_, t)| t),
                    initiator: track.initiator.clone(),
                    kelva,
                    chunks,
                }
            });

        if is_origin {
            entry.origin_hits += 1;
            entry.wire_bytes = entry.wire_bytes.saturating_add(wire_bytes);
        } else {
            entry.cache_hits += 1;
        }
        if !entry.cache_sources.contains(&track.cache_source) {
            entry.cache_sources.push(track.cache_source.clone());
        }
    }

    // Reconcile exact socket-level origin hit counts from the shaper proxy.
    for (proxy_url, &hits) in proxy_origin_hits {
        if let Some(res) = resources_by_url.get_mut(proxy_url) {
            res.origin_hits = hits;
        }
    }

    // Add stream chunk, paint, longtask, shift, and step events to timeline.
    if let Some(doc_res) = resources_by_url
        .get(url)
        .or_else(|| resources_by_url.get(&normalized_url))
        .or_else(|| {
            resources_by_url
                .values()
                .find(|r| r.resource_type.eq_ignore_ascii_case("Document"))
        })
    {
        for chunk in &doc_res.chunks {
            let slot_note = chunk.swapped_slot.as_deref().map_or_else(String::new, |s| {
                format!(" -> swapped [data-kv-slot=\"{s}\"]")
            });
            let kelva_attr = chunk
                .swapped_slot
                .as_deref()
                .map(|s| mapper.attribute_slot(url_path(url), s));
            timeline.push(TimelineEvent {
                ts_ms: chunk.ts_ms,
                kind: "stream_chunk".to_owned(),
                label: format!("STREAM chunk #{}", chunk.index),
                detail: Some(format!("({} B wire){slot_note}", chunk.wire_bytes)),
                initiator: None,
                kelva: kelva_attr,
            });
        }
    }

    if let Some(fcp) = vitals.fcp_ms {
        timeline.push(TimelineEvent {
            ts_ms: fcp,
            kind: "paint".to_owned(),
            label: "PAINT FP, FCP".to_owned(),
            detail: None,
            initiator: None,
            kelva: None,
        });
    }
    if let Some(lcp) = vitals.lcp_ms {
        timeline.push(TimelineEvent {
            ts_ms: lcp,
            kind: "paint".to_owned(),
            label: "PAINT LCP".to_owned(),
            detail: vitals.lcp_selector.as_ref().map(|s| format!("({s})")),
            initiator: None,
            kelva: None,
        });
    }
    if let Some(load) = vitals.load_ms {
        timeline.push(TimelineEvent {
            ts_ms: load,
            kind: "event".to_owned(),
            label: "EVENT window.load".to_owned(),
            detail: None,
            initiator: None,
            kelva: None,
        });
    }
    for lt in &vitals.long_tasks {
        let initiator = if lt.script_url.is_some() || lt.function_name.is_some() {
            Some(InitiatorInfo {
                kind: "script".to_owned(),
                url: lt.script_url.clone(),
                function_name: lt.function_name.clone(),
                line: lt.line,
                column: lt.column,
                note: lt.function_name.clone(),
            })
        } else {
            None
        };
        let kelva = lt
            .script_url
            .as_deref()
            .and_then(|u| mapper.attribute_url(u));
        timeline.push(TimelineEvent {
            ts_ms: lt.ts_ms,
            kind: "longtask".to_owned(),
            label: format!("LONGTASK {:.1} ms", lt.duration_ms),
            detail: Some(format!("(blocking: {:.1} ms)", lt.blocking_ms)),
            initiator,
            kelva,
        });
    }
    for sh in &vitals.layout_shifts {
        if sh.had_recent_input || sh.value <= 0.0 {
            continue;
        }
        let sel = sh.selectors.first().map_or("element", String::as_str);
        let slot_note = sh.after_slot.as_deref().map_or_else(String::new, |s| {
            format!(" (after [data-kv-slot=\"{s}\"] swap)")
        });
        timeline.push(TimelineEvent {
            ts_ms: sh.ts_ms,
            kind: "layout_shift".to_owned(),
            label: format!("SHIFT +{:.3} on {sel}", sh.value),
            detail: (!slot_note.is_empty()).then_some(slot_note),
            initiator: None,
            kelva: None,
        });
    }

    // Partition samples into phases.
    let fcp_bound = vitals.fcp_ms.unwrap_or(f64::INFINITY);
    let load_bound = vitals.load_ms.unwrap_or(f64::INFINITY);
    let first_step_ms = step_executions
        .first()
        .map_or(f64::INFINITY, |s| s.start_ms);

    let pre_fcp_samples: Vec<&RequestSample> = samples
        .iter()
        .filter(|s| s.ts_ms <= fcp_bound && s.ts_ms < first_step_ms)
        .collect();
    let fcp_to_load_samples: Vec<&RequestSample> = samples
        .iter()
        .filter(|s| s.ts_ms > fcp_bound && s.ts_ms <= load_bound && s.ts_ms < first_step_ms)
        .collect();
    let post_load_samples: Vec<&RequestSample> = samples
        .iter()
        .filter(|s| s.ts_ms > load_bound && s.ts_ms < first_step_ms)
        .collect();

    let mut step_phases = Vec::with_capacity(step_executions.len());
    for (idx, step) in step_executions.iter().enumerate() {
        let next_start = step_executions
            .get(idx + 1)
            .map_or(f64::INFINITY, |s| s.start_ms);
        let step_samples: Vec<&RequestSample> = samples
            .iter()
            .filter(|s| s.ts_ms >= step.start_ms && s.ts_ms < next_start)
            .collect();
        let summary = aggregate_phase(&step_samples);
        let soft_nav = if !step.from_path.is_empty()
            && !step.to_path.is_empty()
            && step.from_path != step.to_path
        {
            Some(SoftNavSummary {
                from: step.from_path.clone(),
                to: step.to_path.clone(),
                origin_requests: summary.origin_requests,
                prefetch_hits: summary.cache_or_sw_requests,
                swap_to_paint_ms: step.paint_ms,
            })
        } else {
            None
        };

        timeline.push(TimelineEvent {
            ts_ms: step.start_ms,
            kind: "step".to_owned(),
            label: format!("STEP {}", step.raw),
            detail: step.paint_ms.map(|p| format!("(paint: {p:.1} ms)")),
            initiator: None,
            kelva: None,
        });
        if let Some(ref sn) = soft_nav {
            timeline.push(TimelineEvent {
                ts_ms: step.end_ms,
                kind: "softnav".to_owned(),
                label: format!("SOFTNAV {} -> {}", sn.from, sn.to),
                detail: Some(format!(
                    "({} origin requests, {} prefetch/cache hits)",
                    sn.origin_requests, sn.prefetch_hits
                )),
                initiator: None,
                kelva: None,
            });
        }

        step_phases.push(StepPhaseSummary {
            index: step.index,
            step: step.raw.clone(),
            start_ms: step.start_ms,
            end_ms: step.end_ms,
            paint_ms: step.paint_ms,
            summary,
            soft_nav,
        });
    }

    let all_samples: Vec<&RequestSample> = samples.iter().collect();
    let phases = PhasesRecord {
        pre_fcp: aggregate_phase(&pre_fcp_samples),
        fcp_to_load: aggregate_phase(&fcp_to_load_samples),
        post_load_idle: aggregate_phase(&post_load_samples),
        steps: step_phases,
        total: aggregate_phase(&all_samples),
    };

    timeline.sort_by(|a, b| a.ts_ms.total_cmp(&b.ts_ms));

    let resources: Vec<ResourceRecord> = resources_by_url.into_values().collect();
    let duplicate_origin_fetches: u32 = resources
        .iter()
        .map(|r| r.origin_hits.saturating_sub(1))
        .sum();
    let doc_res = resources
        .iter()
        .find(|r| r.url == url || r.url == normalized_url)
        .or_else(|| {
            resources
                .iter()
                .find(|r| r.resource_type.eq_ignore_ascii_case("Document"))
        });
    let summary = SummaryRecord {
        unique_urls: resources.len(),
        duplicate_origin_fetches,
        inline_loader_detected: observer
            .get("inline_loader")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        document_stream_chunks: doc_res.map_or(0, |r| r.chunks.len()),
        document_status: doc_res.and_then(|r| r.status),
        document_encoding: doc_res.and_then(|r| r.content_encoding.clone()),
        trace_path: args.trace.as_ref().map(|p| p.display().to_string()),
        filmstrip_dir: args.filmstrip.as_ref().map(|p| p.display().to_string()),
    };

    let initial_mem = memory_snapshots.first().cloned();
    let memory = MemoryRecord {
        initial: initial_mem,
        final_snapshot: final_mem,
        snapshots: memory_snapshots,
    };

    FlightRecord {
        schema_version: FLIGHT_RECORD_SCHEMA_VERSION,
        url: url.to_owned(),
        profile: NetworkProfileRecord {
            name: profile.name.to_owned(),
            rtt_ms: profile.rtt_ms,
            down_kbps: profile.down_kbps,
            up_kbps: profile.up_kbps,
            cpu_rate: args.cpu,
            viewport_width: viewport.0,
            viewport_height: viewport.1,
        },
        manifests: mapper.info.clone(),
        vitals,
        phases,
        timeline,
        resources,
        console,
        memory,
        summary,
        budget_violations: Vec::new(),
    }
}

fn parse_cdp_initiator(val: &Value) -> Option<InitiatorInfo> {
    let kind = val.get("type").and_then(Value::as_str)?.to_owned();
    if let Some(frame) = val
        .get("stack")
        .and_then(|s| s.get("callFrames"))
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
    {
        return Some(InitiatorInfo {
            kind,
            url: frame.get("url").and_then(Value::as_str).map(str::to_owned),
            function_name: frame
                .get("functionName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            line: frame
                .get("lineNumber")
                .and_then(Value::as_u64)
                .map(|l| (l as u32) + 1),
            column: frame
                .get("columnNumber")
                .and_then(Value::as_u64)
                .map(|c| (c as u32) + 1),
            note: None,
        });
    }
    Some(InitiatorInfo {
        kind,
        url: val.get("url").and_then(Value::as_str).map(str::to_owned),
        function_name: None,
        line: val
            .get("lineNumber")
            .and_then(Value::as_u64)
            .map(|l| (l as u32) + 1),
        column: val
            .get("columnNumber")
            .and_then(Value::as_u64)
            .map(|c| (c as u32) + 1),
        note: None,
    })
}

fn get_header_ci(headers: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.as_str())
        .map(str::to_owned)
}

fn parse_viewport(raw: &str) -> Result<(u32, u32), String> {
    let (w, h) = raw
        .split_once('x')
        .or_else(|| raw.split_once('X'))
        .ok_or_else(|| format!("invalid --viewport {raw:?} (expected WxH, e.g. 1280x800)"))?;
    let width = w
        .parse::<u32>()
        .map_err(|_| format!("invalid viewport width in {raw:?}"))?;
    let height = h
        .parse::<u32>()
        .map_err(|_| format!("invalid viewport height in {raw:?}"))?;
    if width == 0 || height == 0 {
        return Err(format!("viewport dimensions must be positive: {raw:?}"));
    }
    Ok((width, height))
}

fn parse_step(raw: &str) -> Result<StepAction, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty --do step".to_owned());
    }
    let (cmd_tok, rest) = take_step_arg(trimmed)?;
    let cmd = cmd_tok.value.as_str();

    match cmd {
        "wait" => {
            if rest.is_empty() {
                return Err(format!("unknown wait target in --do {raw:?}"));
            }
            let (target_tok, after_target) = take_step_arg(rest)?;
            match target_tok.value.as_str() {
                "fcp" if after_target.is_empty() => Ok(StepAction::WaitFcp),
                "lcp" if after_target.is_empty() => Ok(StepAction::WaitLcp),
                "load" if after_target.is_empty() => Ok(StepAction::WaitLoad),
                "idle" if after_target.is_empty() => Ok(StepAction::WaitIdle),
                "selector" => {
                    let s = parse_single_rest_arg(
                        after_target,
                        "wait selector requires a CSS selector",
                        raw,
                    )?;
                    if s.is_empty() {
                        return Err("wait selector requires a CSS selector".to_owned());
                    }
                    Ok(StepAction::WaitSelector(s))
                }
                other if after_target.is_empty() => {
                    if let Some(ms_str) = other.strip_suffix("ms") {
                        let ms = ms_str
                            .trim()
                            .parse::<u64>()
                            .map_err(|_| format!("invalid wait duration in {raw:?}"))?;
                        Ok(StepAction::WaitMs(ms))
                    } else {
                        Err(format!("unknown wait target in --do {raw:?}"))
                    }
                }
                _ => Err(format!("unknown wait target in --do {raw:?}")),
            }
        }
        "click" => {
            let sel = parse_single_rest_arg(rest, "click requires a CSS selector", raw)?;
            if sel.is_empty() {
                return Err("click requires a CSS selector".to_owned());
            }
            Ok(StepAction::Click(sel))
        }
        "hover" => {
            let sel = parse_single_rest_arg(rest, "hover requires a CSS selector", raw)?;
            if sel.is_empty() {
                return Err("hover requires a CSS selector".to_owned());
            }
            Ok(StepAction::Hover(sel))
        }
        "type" => {
            if rest.is_empty() {
                return Err(format!("type requires `<css> <text>`, got {raw:?}"));
            }
            let (sel_tok, text_rest) = take_step_arg(rest)?;
            if sel_tok.value.is_empty() || !sel_tok.had_trailing_space {
                return Err(format!("type requires `<css> <text>`, got {raw:?}"));
            }
            let text = parse_single_rest_or_empty_quoted(text_rest, raw)?;
            Ok(StepAction::Type(sel_tok.value, text))
        }
        "press" => {
            if rest.is_empty() {
                return Err("press requires a key name".to_owned());
            }
            let key = parse_single_rest_or_empty_quoted(rest, raw)?;
            if key.is_empty() {
                return Err("press requires a key name".to_owned());
            }
            Ok(StepAction::Press(key))
        }
        "scroll" => {
            if rest.is_empty() {
                return Err(format!("scroll requires finite `<x> <y>`, got {raw:?}"));
            }
            let (x_tok, y_rest) = take_step_arg(rest)?;
            if y_rest.is_empty() {
                return Err(format!("scroll requires finite `<x> <y>`, got {raw:?}"));
            }
            let (y_tok, extra) = take_step_arg(y_rest)?;
            if !extra.is_empty() {
                return Err(format!("scroll requires finite `<x> <y>`, got {raw:?}"));
            }
            let x = x_tok
                .value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("scroll requires finite `<x> <y>`, got {raw:?}"))?;
            let y = y_tok
                .value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("scroll requires finite `<x> <y>`, got {raw:?}"))?;
            Ok(StepAction::Scroll(x, y))
        }
        "scroll-to" => {
            let sel = parse_single_rest_arg(rest, "scroll-to requires a CSS selector", raw)?;
            if sel.is_empty() {
                return Err("scroll-to requires a CSS selector".to_owned());
            }
            Ok(StepAction::ScrollTo(sel))
        }
        "back" => Ok(StepAction::Back),
        "forward" => Ok(StepAction::Forward),
        "reload" => Ok(StepAction::Reload),
        "gc" => Ok(StepAction::Gc),
        "http" => {
            if rest.is_empty() {
                return Err(format!("http requires `<METHOD> <url>`, got {raw:?}"));
            }
            let (method_tok, url_rest) = take_step_arg(rest)?;
            if method_tok.value.is_empty() || url_rest.is_empty() {
                return Err(format!("http requires `<METHOD> <url>`, got {raw:?}"));
            }
            let target_url = parse_single_rest_arg(
                url_rest,
                &format!("http requires `<METHOD> <url>`, got {raw:?}"),
                raw,
            )?;
            Ok(StepAction::Http(
                method_tok.value.trim().to_ascii_uppercase(),
                target_url.trim().to_owned(),
            ))
        }
        other => Err(format!("unknown --do command {other:?} in {raw:?}")),
    }
}

struct ParsedStepToken {
    value: String,
    was_quoted: bool,
    had_trailing_space: bool,
}

fn take_step_arg(input: &str) -> Result<(ParsedStepToken, &str), String> {
    let s = input.trim_start();
    let mut chars = s.char_indices();
    let Some((_, first)) = chars.next() else {
        return Ok((
            ParsedStepToken {
                value: String::new(),
                was_quoted: false,
                had_trailing_space: false,
            },
            "",
        ));
    };

    if first == '"' || first == '\'' {
        let quote = first;
        let mut out = String::new();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\\' && quote == '"' {
                let Some((_, escaped)) = chars.next() else {
                    return Err(format!("unterminated escape in --do argument: {input:?}"));
                };
                match escaped {
                    '"' | '\\' => out.push(escaped),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else if ch == '\\' && quote == '\'' {
                if let Some((_, next_ch)) = chars.clone().next()
                    && (next_ch == '\'' || next_ch == '\\')
                {
                    let _ = chars.next();
                    out.push(next_ch);
                } else {
                    out.push('\\');
                }
            } else if ch == quote {
                let after = &s[idx + ch.len_utf8()..];
                if let Some(next_ch) = after.chars().next()
                    && !next_ch.is_whitespace()
                {
                    return Err(format!(
                        "unexpected characters immediately after closing quote in --do argument: {input:?}"
                    ));
                }
                let trimmed_after = after.trim_start();
                let had_trailing_space = after.len() != trimmed_after.len() || !after.is_empty();
                return Ok((
                    ParsedStepToken {
                        value: out,
                        was_quoted: true,
                        had_trailing_space,
                    },
                    trimmed_after,
                ));
            } else {
                out.push(ch);
            }
        }
        return Err(format!(
            "unterminated {quote} quote in --do argument: {input:?}"
        ));
    }

    // Unquoted argument: keep mid-token quotes (e.g. `#el[data-x="foo bar"]`) intact while
    // preventing whitespace inside embedded attribute quotes from splitting the token.
    let mut in_embedded_quote: Option<char> = None;
    let mut end_idx = s.len();
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_embedded_quote == Some('"') {
            escaped = true;
            continue;
        }
        if let Some(q) = in_embedded_quote {
            if ch == q {
                in_embedded_quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            in_embedded_quote = Some(ch);
        } else if ch.is_whitespace() {
            end_idx = idx;
            break;
        }
    }
    if let Some(q) = in_embedded_quote {
        return Err(format!(
            "unterminated {q} quote inside --do argument: {input:?}"
        ));
    }

    let after = &s[end_idx..];
    let trimmed_after = after.trim_start();
    let had_trailing_space = !after.is_empty();
    Ok((
        ParsedStepToken {
            value: s[..end_idx].to_owned(),
            was_quoted: false,
            had_trailing_space,
        },
        trimmed_after,
    ))
}

fn parse_single_rest_arg(rest: &str, empty_err: &str, raw: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(empty_err.to_owned());
    }
    let (tok, remaining) = take_step_arg(trimmed)?;
    if tok.was_quoted {
        if !remaining.is_empty() {
            return Err(format!(
                "unexpected extra arguments after quoted value in --do {raw:?}"
            ));
        }
        Ok(tok.value)
    } else {
        // Backwards compatibility for unquoted multi-word selectors (`click .nav a.primary`).
        Ok(trimmed.to_owned())
    }
}

fn parse_single_rest_or_empty_quoted(rest: &str, raw: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(format!("missing argument in --do {raw:?}"));
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let (tok, remaining) = take_step_arg(trimmed)?;
        if !remaining.is_empty() {
            return Err(format!(
                "unexpected extra arguments after quoted value in --do {raw:?}"
            ));
        }
        Ok(tok.value)
    } else {
        Ok(trimmed.to_owned())
    }
}

fn normalize_inspect_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_owned();
    };
    let after_scheme = &url[scheme_end + 3..];
    if let Some(q_idx) = after_scheme.find(['?', '#']) {
        if !after_scheme[..q_idx].contains('/') {
            let split = scheme_end + 3 + q_idx;
            return format!("{}/{}", &url[..split], &url[split..]);
        }
    } else if !after_scheme.contains('/') {
        return format!("{url}/");
    }
    url.to_owned()
}

fn url_path(url: &str) -> &str {
    if let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    {
        match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "/",
        }
    } else {
        url
    }
}

fn sanitize_filename(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect::record::{BudgetViolation, ManifestInfo, PhaseSummary};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parse_step_supports_double_and_single_quotes_and_preserves_unquoted_backcompat() {
        assert_eq!(
            parse_step(r#"type ".card input" "hello world""#).unwrap(),
            StepAction::Type(".card input".to_owned(), "hello world".to_owned())
        );
        assert_eq!(
            parse_step("type '.card input' 'hello world'").unwrap(),
            StepAction::Type(".card input".to_owned(), "hello world".to_owned())
        );
        assert_eq!(
            parse_step(r#"click ".nav a.primary""#).unwrap(),
            StepAction::Click(".nav a.primary".to_owned())
        );
        assert_eq!(
            parse_step(r#"click '.nav a[data-role="cta"]'"#).unwrap(),
            StepAction::Click(r#".nav a[data-role="cta"]"#.to_owned())
        );
        assert_eq!(
            parse_step(r#"hover ".menu > li.item""#).unwrap(),
            StepAction::Hover(".menu > li.item".to_owned())
        );
        assert_eq!(
            parse_step(r##"scroll-to "#main .section-card""##).unwrap(),
            StepAction::ScrollTo("#main .section-card".to_owned())
        );
        assert_eq!(
            parse_step(r#"wait selector ".async-card [data-ready=\"1\"]""#).unwrap(),
            StepAction::WaitSelector(r#".async-card [data-ready="1"]"#.to_owned())
        );
        assert_eq!(
            parse_step(r#"type #search """#).unwrap(),
            StepAction::Type("#search".to_owned(), String::new())
        );
        assert_eq!(
            parse_step(r#"press " ""#).unwrap(),
            StepAction::Press(" ".to_owned())
        );

        // Backwards-compatible unquoted syntax
        assert_eq!(
            parse_step("type #id hello").unwrap(),
            StepAction::Type("#id".to_owned(), "hello".to_owned())
        );
        assert_eq!(
            parse_step("type #id hello world").unwrap(),
            StepAction::Type("#id".to_owned(), "hello world".to_owned())
        );
        assert_eq!(
            parse_step(r#"wait selector #below-fold-island[data-status="mounted"]"#).unwrap(),
            StepAction::WaitSelector(r#"#below-fold-island[data-status="mounted"]"#.to_owned())
        );
        assert_eq!(
            parse_step("click .nav a.primary").unwrap(),
            StepAction::Click(".nav a.primary".to_owned())
        );
        assert_eq!(parse_step("wait 250ms").unwrap(), StepAction::WaitMs(250));
        assert_eq!(
            parse_step("http post http://127.0.0.1:4174/__ctl/release").unwrap(),
            StepAction::Http(
                "POST".to_owned(),
                "http://127.0.0.1:4174/__ctl/release".to_owned()
            )
        );

        // Error cases
        assert!(parse_step(r#"click ".unterminated"#).is_err());
        assert!(parse_step("type '.card input'").is_err());
        assert!(parse_step(r#"click ".a" ".b""#).is_err());
    }

    #[test]
    fn long_task_attribution_resolves_loaf_char_pos_and_cdp_trace_fallback() {
        let mut sources = HashMap::new();
        sources.insert(
            "http://127.0.0.1:4173/_kv/chunk-a.js".to_owned(),
            vec![ParsedScriptSource {
                start_line: 0,
                start_column: 0,
                source: "const x = 1;\n  function computeHeavy() {\n    return x;\n  }\n"
                    .to_owned(),
            }],
        );
        // "const x = 1;\n" is 13 chars; "  " is 2 chars -> index 15 is line 2, column 3.
        let observer = json!({
            "long_tasks": [
                {
                    "ts_ms": 120.0,
                    "duration_ms": 85.0,
                    "blocking_ms": 35.0,
                    "script_url": "http://127.0.0.1:4173/_kv/chunk-a.js",
                    "function_name": "computeHeavy",
                    "char_pos": 15
                },
                {
                    "ts_ms": 300.0,
                    "duration_ms": 70.0,
                    "blocking_ms": 20.0,
                    "script_url": null
                }
            ]
        });

        let trace_events = vec![
            json!({
                "name": "navigationStart",
                "ts": 1_000_000.0
            }),
            json!({
                "cat": "devtools.timeline",
                "name": "FunctionCall",
                "ts": 1_305_000.0,
                "dur": 65_000.0,
                "args": {
                    "data": {
                        "functionName": "fallbackHandler",
                        "url": "http://127.0.0.1:4173/_kv/chunk-b.js",
                        "lineNumber": 28,
                        "columnNumber": 9
                    }
                }
            }),
        ];

        let tasks = parse_observer_long_tasks(&observer, &sources, &trace_events);
        assert_eq!(tasks.len(), 2);

        assert_eq!(
            tasks[0].script_url.as_deref(),
            Some("http://127.0.0.1:4173/_kv/chunk-a.js")
        );
        assert_eq!(tasks[0].function_name.as_deref(), Some("computeHeavy"));
        assert_eq!(tasks[0].line, Some(2));
        assert_eq!(tasks[0].column, Some(3));

        assert_eq!(
            tasks[1].script_url.as_deref(),
            Some("http://127.0.0.1:4173/_kv/chunk-b.js")
        );
        assert_eq!(tasks[1].function_name.as_deref(), Some("fallbackHandler"));
        assert_eq!(tasks[1].line, Some(28));
        assert_eq!(tasks[1].column, Some(9));
    }

    #[test]
    fn budget_resolution_evaluation_and_report_formatting_work_end_to_end() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "kelvac-inspect-budget-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let toml_path = dir.join("kelva.toml");
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"

[inspect.budgets]
lcp_ms = 2000.0
cls = 0.05
pre_fcp_external_js = 0
console_errors = 0
"#,
        )
        .unwrap();

        let args = InspectArgs {
            command: None,
            url: Some("http://127.0.0.1:4173/".to_owned()),
            network: "fast".to_owned(),
            rtt_ms: None,
            down_kbps: None,
            up_kbps: None,
            cpu: 1.0,
            viewport: "1280x800".to_owned(),
            chrome: None,
            headed: false,
            steps: Vec::new(),
            trace: None,
            filmstrip: None,
            check: false,
            budgets: vec!["lcp_ms=1000".to_owned(), "max_wire_bytes=50000".to_owned()],
        };

        // Passing --budget implicitly enables budget checking and overrides kelva.toml lcp_ms.
        let resolved = resolve_checked_budgets(&toml_path, &args)
            .unwrap()
            .expect("budgets enabled");
        assert_eq!(resolved.lcp_ms, Some(1000.0));
        assert_eq!(resolved.cls, Some(0.05));
        assert_eq!(resolved.pre_fcp_external_js, Some(0));
        assert_eq!(resolved.max_wire_bytes, Some(50000));
        assert_eq!(resolved.console_errors, Some(0));

        let mut record = FlightRecord {
            schema_version: FLIGHT_RECORD_SCHEMA_VERSION,
            url: "http://127.0.0.1:4173/".to_owned(),
            profile: NetworkProfileRecord {
                name: "fast".to_owned(),
                rtt_ms: 0,
                down_kbps: 0,
                up_kbps: 0,
                cpu_rate: 1.0,
                viewport_width: 1280,
                viewport_height: 800,
            },
            manifests: ManifestInfo::default(),
            vitals: VitalsRecord {
                ttfb_ms: Some(15.0),
                fcp_ms: Some(120.0),
                lcp_ms: Some(1250.0),
                cls: 0.01,
                tbt_ms: 0.0,
                ..VitalsRecord::default()
            },
            phases: PhasesRecord {
                pre_fcp: PhaseSummary {
                    external_js_files: 1,
                    ..PhaseSummary::default()
                },
                total: PhaseSummary {
                    wire_bytes: 12_000,
                    ..PhaseSummary::default()
                },
                ..PhasesRecord::default()
            },
            timeline: Vec::new(),
            resources: Vec::new(),
            console: ConsoleRecord::default(),
            memory: MemoryRecord::default(),
            summary: SummaryRecord::default(),
            budget_violations: Vec::new(),
        };

        // Before evaluation, budget_violations is omitted from JSON.
        let clean_json = serde_json::to_string(&record).unwrap();
        assert!(!clean_json.contains("budget_violations"));

        record.budget_violations = evaluate_budgets(&record, &resolved);
        assert_eq!(
            record.budget_violations,
            vec![
                BudgetViolation {
                    metric: "lcp_ms".to_owned(),
                    unit: "ms".to_owned(),
                    limit: 1000.0,
                    actual: 1250.0,
                },
                BudgetViolation {
                    metric: "pre_fcp_external_js".to_owned(),
                    unit: "count".to_owned(),
                    limit: 0.0,
                    actual: 1.0,
                },
            ]
        );

        let failed_json = serde_json::to_string(&record).unwrap();
        assert!(failed_json.contains("\"budget_violations\""));

        let term = format_terminal_report_with_budgets(&record, Some(&resolved));
        assert!(term.contains("BUDGETS"));
        assert!(term.contains("FAIL  lcp_ms"));
        assert!(term.contains("FAIL  pre_fcp_external_js"));
        assert!(term.contains("PASS  cls"));
        assert!(term.contains("Result: 3 passed, 2 failed"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_script_utf16_offset_cpu_profile_fallback_and_all_budget_metrics() {
        // Inline <script> starting at 0-based line 4, col 6 with a surrogate-pair emoji (2 UTF-16 units)
        let inline_script = ParsedScriptSource {
            start_line: 4,
            start_column: 6,
            source: "let tag = '🚀'; fnCall();".to_owned(),
        };
        // "let tag = '" is 11 chars, '🚀' is 2 UTF-16 units, "'; " is 3 chars -> total 16 UTF-16 units to `fnCall`.
        assert_eq!(char_pos_to_line_col(&inline_script, 16), Some((5, 23)));

        // CpuProfile 0-based callFrame fallback requires a matching script_url or function_name;
        // untimed CpuProfile nodes must not be used when neither is known.
        let observer = json!({
            "long_tasks": [
                {
                    "ts_ms": 50.0,
                    "duration_ms": 90.0,
                    "blocking_ms": 40.0,
                    "script_url": "http://127.0.0.1:4173/_kv/graph.js"
                },
                {
                    "ts_ms": 200.0,
                    "duration_ms": 80.0,
                    "blocking_ms": 30.0
                },
                {
                    "ts_ms": 350.0,
                    "duration_ms": 75.0,
                    "blocking_ms": 25.0,
                    "script_url": "http://127.0.0.1:4173/_kv/graph.js",
                    "function_name": "otherFn"
                }
            ]
        });
        let trace = vec![json!({
            "name": "ProfileChunk",
            "args": {
                "data": {
                    "cpuProfile": {
                        "nodes": [
                            { "callFrame": { "functionName": "(root)", "url": "", "lineNumber": -1, "columnNumber": -1 } },
                            { "callFrame": { "functionName": "hydrateGraph", "url": "http://127.0.0.1:4173/_kv/graph.js", "lineNumber": 19, "columnNumber": 4 } }
                        ]
                    }
                }
            }
        })];
        let tasks = parse_observer_long_tasks(&observer, &HashMap::new(), &trace);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].function_name.as_deref(), Some("hydrateGraph"));
        assert_eq!(
            tasks[0].script_url.as_deref(),
            Some("http://127.0.0.1:4173/_kv/graph.js")
        );
        assert_eq!(tasks[0].line, Some(20));
        assert_eq!(tasks[0].column, Some(5));

        assert_eq!(tasks[1].script_url, None);
        assert_eq!(tasks[1].function_name, None);
        assert_eq!(tasks[1].line, None);
        assert_eq!(tasks[1].column, None);

        assert_eq!(tasks[2].function_name.as_deref(), Some("otherFn"));
        assert_eq!(tasks[2].line, None);
        assert_eq!(tasks[2].column, None);

        // Explicit nonexistent --config must fail even when --budget is supplied.
        let missing_cfg = Path::new("/nonexistent/custom-kelva.toml");
        let budget_args = InspectArgs {
            command: None,
            url: Some("http://127.0.0.1:4173/".to_owned()),
            network: "fast".to_owned(),
            rtt_ms: None,
            down_kbps: None,
            up_kbps: None,
            cpu: 1.0,
            viewport: "1280x800".to_owned(),
            chrome: None,
            headed: false,
            steps: Vec::new(),
            trace: None,
            filmstrip: None,
            check: false,
            budgets: vec!["lcp_ms=1000".to_owned()],
        };
        let err = resolve_checked_budgets(missing_cfg, &budget_args).unwrap_err();
        assert!(err.contains("file not found"), "unexpected error: {err}");

        assert!(OBSERVER_JS.contains("'long-animation-frame'"));
        assert!(OBSERVER_JS.contains("sourceCharPosition"));
        assert!(OBSERVER_JS.contains("sourceFunctionName"));

        // Verify all 11 budget metrics trigger violations when exceeded.
        let strict_budgets = InspectBudgetsConfig {
            ttfb_ms: Some(10.0),
            fcp_ms: Some(50.0),
            lcp_ms: Some(100.0),
            cls: Some(0.01),
            tbt_ms: Some(20.0),
            inp_ms: Some(50.0),
            pre_fcp_external_js: Some(0),
            duplicate_origin_fetches: Some(0),
            max_wire_bytes: Some(1000),
            console_errors: Some(0),
            csp_violations: Some(0),
        };
        let failing_record = FlightRecord {
            schema_version: FLIGHT_RECORD_SCHEMA_VERSION,
            url: "http://127.0.0.1:4173/".to_owned(),
            profile: NetworkProfileRecord {
                name: "fast".to_owned(),
                rtt_ms: 0,
                down_kbps: 0,
                up_kbps: 0,
                cpu_rate: 1.0,
                viewport_width: 1280,
                viewport_height: 800,
            },
            manifests: ManifestInfo::default(),
            vitals: VitalsRecord {
                ttfb_ms: Some(25.0),
                fcp_ms: Some(80.0),
                lcp_ms: Some(200.0),
                cls: 0.15,
                tbt_ms: 45.0,
                inp_ms: Some(90.0),
                ..VitalsRecord::default()
            },
            phases: PhasesRecord {
                pre_fcp: PhaseSummary {
                    external_js_files: 2,
                    ..PhaseSummary::default()
                },
                total: PhaseSummary {
                    wire_bytes: 2048,
                    ..PhaseSummary::default()
                },
                ..PhasesRecord::default()
            },
            timeline: Vec::new(),
            resources: Vec::new(),
            console: ConsoleRecord {
                errors: vec![ConsoleEntry {
                    ts_ms: 1.0,
                    level: "error".to_owned(),
                    text: "boom".to_owned(),
                    url: None,
                    line: None,
                }],
                warnings: Vec::new(),
                csp_violations: vec![CspViolation {
                    ts_ms: 2.0,
                    violated_directive: "script-src".to_owned(),
                    blocked_uri: None,
                    source_file: None,
                    line: None,
                }],
            },
            memory: MemoryRecord::default(),
            summary: SummaryRecord {
                duplicate_origin_fetches: 1,
                ..SummaryRecord::default()
            },
            budget_violations: Vec::new(),
        };
        let violations = evaluate_budgets(&failing_record, &strict_budgets);
        assert_eq!(violations.len(), 11);
    }
}
