use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::num::{NonZeroU16, NonZeroU64};
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Args;
use kelvac_frontend::{CompileOutput, FrontendDiagnostic, compile_project};
use kelvac_ir::{DiagnosticLevel, DiscoverOutput};
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};

use crate::config::KelvaConfig;
use crate::dev_output::DevOutput;
use crate::dev_server::{DevServerHandle, DevState, start_dev_server};
use crate::interp::{HotReloadKind, IrInterpreter};
use crate::plugin_runner::PluginRegistry;
use crate::writer::canonical_or_self;
use crate::{
    RunOptions, print_frontend_diagnostics, run_configured_plugins, run_discovery_phase,
    write_manifest,
};

const DEFAULT_POLL_MS: u64 = 150;
const BACKEND_READY_TIMEOUT: Duration = Duration::from_secs(60);
const WATCH_DEBOUNCE: Duration = Duration::from_millis(50);
const WATCH_IDLE_TIMEOUT: Duration = Duration::from_millis(250);
const MANIFEST_RETRY_DELAY: Duration = Duration::from_millis(50);
const MANIFEST_MAX_RETRIES: u8 = 5;
const CHILD_LOG_BUFFER_LINES: usize = 100;

#[derive(Debug, Args)]
pub struct DevArgs {
    /// Perform initial dev build and exit cleanly
    #[arg(long)]
    pub once: bool,

    /// Use polling instead of OS file events, with the given interval in milliseconds
    #[arg(long)]
    pub poll_ms: Option<NonZeroU64>,

    /// Dev proxy listen host (default: 127.0.0.1)
    #[arg(long)]
    pub host: Option<String>,

    /// Dev proxy listen port
    #[arg(long)]
    pub port: Option<NonZeroU16>,

    /// Backend target port
    #[arg(long)]
    pub backend_port: Option<NonZeroU16>,

    /// Disable the built-in dev reverse proxy and SSE server
    #[arg(long)]
    pub no_proxy: bool,
}

pub fn run_dev(config_path: &Path, args: &DevArgs, opts: RunOptions) -> ExitCode {
    let mut config = match KelvaConfig::load(config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let host = args.host.clone().unwrap_or_else(|| config.dev.host.clone());
    let port = args.port.map_or(config.dev.port, NonZeroU16::get);
    let backend_port = args
        .backend_port
        .map_or(config.dev.backend_port, NonZeroU16::get);
    if port == backend_port {
        eprintln!("error: dev proxy port and backend port must differ (both are {port})");
        return ExitCode::FAILURE;
    }

    let start_proxy = !args.once
        && !args.no_proxy
        && (config.dev.configured
            || args.host.is_some()
            || args.port.is_some()
            || args.backend_port.is_some());

    let output = Arc::new(DevOutput::new(opts.quiet, opts.verbose));

    if !args.once && !config.dev.configured && !start_proxy && !opts.quiet {
        output.kelvac_warn(&format!(
            "no [dev] section found in {}; watching compiler outputs without dev proxy or backend",
            config_path.display()
        ));
    }

    if !args.once {
        output.header();
    }

    let registry = PluginRegistry::with_builtins();

    let mut interp: Option<IrInterpreter> = None;
    let mut cached_discovered: Option<DiscoverOutput> = None;
    let mut compiled_build_hash: u32 = 0;
    let mut watched_extra: Vec<PathBuf> = Vec::new();
    let mut initial_errors: Vec<FrontendDiagnostic> = Vec::new();

    let compile_start = Instant::now();
    if !args.once {
        output.step_pending("compiler", "compiling...");
    }
    match compile_for_dev(&config, &registry, true, true, &mut cached_discovered) {
        Ok(initial) => {
            print_frontend_diagnostics(&initial.diagnostics);
            watched_extra = collect_manifest_source_files(&config.config_dir, &initial);
            compiled_build_hash = initial.ir.build_hash;
            let initial_interp = IrInterpreter::new(initial.ir);
            let routes = initial_interp.module().routes.len();
            let components = initial_interp.module().components.len();
            if output.is_verbose() {
                if !output.is_quiet() {
                    println!(
                        "dev ready (build_hash=0x{:08X}, components={components}, routes={routes})",
                        initial_interp.module().build_hash,
                    );
                }
            } else if args.once {
                if !output.is_quiet() {
                    println!("dev ready ({routes} routes, {components} components)");
                }
            } else {
                output.step_done(
                    "compiler",
                    &format!("{routes} routes, {components} components"),
                    compile_start.elapsed(),
                );
            }
            interp = Some(initial_interp);
        }
        Err(diags) => {
            if !args.once {
                output.step_fail("compiler", "compile failed");
            }
            print_frontend_diagnostics(&diags);
            if args.once {
                return ExitCode::FAILURE;
            }
            initial_errors = diags;
        }
    }

    if args.once {
        return ExitCode::SUCCESS;
    }

    if config.dev.backend_cmd.is_some() && !is_port_available(backend_port) {
        output.kelvac_error(&format!(
            "backend port 127.0.0.1:{backend_port} is already in use; stop the existing process or pass --backend-port"
        ));
        return ExitCode::FAILURE;
    }

    let shutdown = install_shutdown_handler();

    let mut proxy_addr: Option<SocketAddr> = None;
    let (dev_state, _server_handle): (Option<Arc<DevState>>, Option<DevServerHandle>) =
        if start_proxy {
            let state = Arc::new(DevState::new(
                interp.clone(),
                compiled_build_hash,
                initial_errors,
                backend_port,
            ));
            match start_dev_server(&host, port, Arc::clone(&state)) {
                Ok((addr, handle)) => {
                    proxy_addr = Some(addr);
                    if output.is_verbose() && !output.is_quiet() {
                        println!(
                            "dev proxy listening on http://{addr} (backend http://127.0.0.1:{backend_port})"
                        );
                    }
                    (Some(state), Some(handle))
                }
                Err(err) => {
                    output.kelvac_error(&format!(
                        "failed to start dev proxy on {host}:{port}: {err}"
                    ));
                    return ExitCode::FAILURE;
                }
            }
        } else {
            (None, None)
        };

    let mut frontend_child = config.dev.frontend_cmd.as_deref().and_then(|cmd| {
        let frontend_start = Instant::now();
        output.step_pending("frontend", "starting...");
        match ManagedChild::spawn("frontend", cmd, &config.config_dir, &[], &output) {
            Ok(child) => {
                output.step_done("frontend", "watching", frontend_start.elapsed());
                Some(child)
            }
            Err(err) => {
                output.step_fail("frontend", &err);
                if output.is_verbose() {
                    eprintln!("error: {err}");
                }
                None
            }
        }
    });
    let mut frontend_exit_reported = false;

    let mut backend_child: Option<ManagedChild> = None;
    let mut backend_exit_reported = false;
    if let Some(cmd) = config.dev.backend_cmd.as_deref() {
        if interp.is_some() {
            if let Some(state) = &dev_state {
                state.set_backend_ready(false);
            }
            let backend_start = Instant::now();
            output.step_pending("backend", "starting...");
            match start_or_restart_backend(
                &mut backend_child,
                cmd,
                &config.config_dir,
                backend_port,
                &shutdown,
                &output,
            ) {
                Ok(()) => {
                    if let Some(state) = &dev_state {
                        state.set_backend_ready(true);
                    }
                    output.step_done("backend", "ready", backend_start.elapsed());
                }
                Err(err) => {
                    backend_exit_reported = true;
                    output.step_fail("backend", &err);
                    if output.is_verbose() {
                        eprintln!("error: {err}");
                    } else if let Some(child) = &backend_child {
                        output.child_failure_logs("backend", &child.captured_logs());
                    }
                    if let Some(state) = &dev_state {
                        state.set_diagnostics(vec![synthetic_diagnostic("E_BACKEND", err)]);
                    }
                }
            }
        }
    } else if let Some(state) = &dev_state {
        state.set_backend_ready(true);
    }

    if let Some(addr) = proxy_addr {
        output.local_url(addr);
    }

    let mut watcher =
        create_file_watcher(args.poll_ms, config_path, &config, &watched_extra, &output);
    let mut last_asset_snapshot =
        read_frontend_asset_snapshot(&config.config_dir, &config.chunk_base)
            .ok()
            .flatten();
    let mut manifest_retry_at: Option<Instant> = None;
    let mut manifest_retries_left: u8 = 0;

    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        if !frontend_exit_reported
            && let Some(child) = frontend_child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            frontend_exit_reported = true;
            thread::sleep(Duration::from_millis(30));
            output.kelvac_warn(&format!(
                "frontend watcher process exited with status {status}"
            ));
            output.child_failure_logs("frontend", &child.captured_logs());
        }

        if !backend_exit_reported
            && let Some(child) = backend_child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            backend_exit_reported = true;
            thread::sleep(Duration::from_millis(30));
            let msg = format!("backend process exited with status {status}");
            output.kelvac_error(&msg);
            output.child_failure_logs("backend", &child.captured_logs());
            if let Some(state) = &dev_state {
                state.set_backend_ready(false);
                state.set_diagnostics(vec![synthetic_diagnostic("E_BACKEND", msg)]);
            }
        }

        let mut wait_timeout = WATCH_IDLE_TIMEOUT;
        if let Some(retry_at) = manifest_retry_at {
            let now = Instant::now();
            if now >= retry_at {
                manifest_retry_at = None;
                handle_asset_manifest_update(
                    &config.config_dir,
                    &config.chunk_base,
                    &mut last_asset_snapshot,
                    &mut manifest_retry_at,
                    &mut manifest_retries_left,
                    dev_state.as_deref(),
                    &output,
                );
                continue;
            }
            wait_timeout = wait_timeout.min(retry_at.saturating_duration_since(now));
        }

        let Some(batch) =
            watcher.wait_for_changes(wait_timeout, config_path, &config, &watched_extra)
        else {
            continue;
        };
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        let reload_start = Instant::now();
        let code_changed = !batch.code_paths.is_empty() || batch.config_changed;
        let actions_changed = !batch.action_paths.is_empty();
        let backend_changed = !batch.backend_paths.is_empty();
        let css_changed = !batch.css_paths.is_empty();
        let asset_manifest_changed = batch.asset_manifest_changed;

        if css_changed && !code_changed && !actions_changed && !backend_changed {
            let css_summary = format_changed_paths(&batch.css_paths, &config.config_dir);
            let manifest_has_stylesheets = last_asset_snapshot
                .as_ref()
                .is_some_and(|s| !s.stylesheets.is_empty());
            if frontend_child.is_none() || !manifest_has_stylesheets {
                if output.is_verbose() {
                    if !output.is_quiet() {
                        println!("dev reload [css-update]");
                    }
                } else {
                    output.kelvac_event("css", &css_summary, Some(reload_start.elapsed()));
                }
                if let Some(state) = &dev_state {
                    let ts = now_epoch_millis();
                    let stylesheets = last_asset_snapshot.as_ref().map(|s| &s.stylesheets);
                    let payload = css_update_payload(stylesheets, ts);
                    state.broadcast_sse("css-update", &payload);
                }
            }
            if asset_manifest_changed {
                manifest_retries_left = MANIFEST_MAX_RETRIES;
                handle_asset_manifest_update(
                    &config.config_dir,
                    &config.chunk_base,
                    &mut last_asset_snapshot,
                    &mut manifest_retry_at,
                    &mut manifest_retries_left,
                    dev_state.as_deref(),
                    &output,
                );
            }
            continue;
        }

        if !code_changed && !actions_changed && !backend_changed {
            if asset_manifest_changed {
                manifest_retries_left = MANIFEST_MAX_RETRIES;
                handle_asset_manifest_update(
                    &config.config_dir,
                    &config.chunk_base,
                    &mut last_asset_snapshot,
                    &mut manifest_retry_at,
                    &mut manifest_retries_left,
                    dev_state.as_deref(),
                    &output,
                );
            }
            continue;
        }

        if backend_changed && !code_changed && !actions_changed {
            let backend_summary = format_changed_paths(&batch.backend_paths, &config.config_dir);
            if output.is_verbose() {
                if !output.is_quiet() {
                    println!("dev reload [backend-restart]");
                }
            } else {
                let detail = if backend_summary.is_empty() {
                    "restarting...".to_owned()
                } else {
                    format!("{backend_summary} (restarting...)")
                };
                output.kelvac_event("backend", &detail, None);
            }
            if let Some(cmd) = config.dev.backend_cmd.as_deref() {
                backend_exit_reported = false;
                if let Some(state) = &dev_state {
                    state.set_backend_ready(false);
                }
                if let Err(err) = start_or_restart_backend(
                    &mut backend_child,
                    cmd,
                    &config.config_dir,
                    backend_port,
                    &shutdown,
                    &output,
                ) {
                    backend_exit_reported = true;
                    output.kelvac_error(&err);
                    if let Some(child) = &backend_child {
                        output.child_failure_logs("backend", &child.captured_logs());
                    }
                    if let Some(state) = &dev_state {
                        state.set_diagnostics(vec![synthetic_diagnostic("E_BACKEND", err)]);
                    }
                    continue;
                }
                if let Some(state) = &dev_state {
                    state.set_backend_ready(true);
                }
                output.kelvac_event("ready", "backend restarted", Some(reload_start.elapsed()));
            }
            if asset_manifest_changed
                && let Ok(Some(snap)) =
                    read_frontend_asset_snapshot(&config.config_dir, &config.chunk_base)
            {
                last_asset_snapshot = Some(snap);
            }
            if let Some(state) = &dev_state {
                state.clear_diagnostics();
                state.broadcast_sse("full-reload", "{}");
            }
            continue;
        }

        let mut changed_code_paths = batch.code_paths;
        changed_code_paths.extend(batch.action_paths);
        changed_code_paths.extend(batch.backend_paths);
        changed_code_paths.sort();
        changed_code_paths.dedup();
        let code_summary = format_changed_paths(&changed_code_paths, &config.config_dir);

        match KelvaConfig::load(config_path) {
            Ok(reloaded_cfg) => config = reloaded_cfg,
            Err(err) => {
                output.kelvac_error(&err.to_string());
                if let Some(state) = &dev_state {
                    state.set_diagnostics(vec![synthetic_diagnostic("E_CONFIG", err.to_string())]);
                }
                continue;
            }
        }
        if batch.config_changed {
            watcher.sync(config_path, &config, &watched_extra);
        }

        let compiled = match compile_for_dev(
            &config,
            &registry,
            false,
            actions_changed || cached_discovered.is_none(),
            &mut cached_discovered,
        ) {
            Ok(out) => out,
            Err(diags) => {
                print_frontend_diagnostics(&diags);
                if let Some(state) = &dev_state {
                    state.set_diagnostics(diags);
                }
                continue;
            }
        };
        print_frontend_diagnostics(&compiled.diagnostics);
        let next_watched_extra = collect_manifest_source_files(&config.config_dir, &compiled);
        if next_watched_extra != watched_extra {
            watched_extra = next_watched_extra;
            watcher.sync(config_path, &config, &watched_extra);
        }

        let build_hash = compiled.ir.build_hash;
        let reload_kind = if let Some(current_interp) = &interp {
            if actions_changed || backend_changed {
                HotReloadKind::SchemaChanged
            } else {
                current_interp.classify_reload(&compiled.ir)
            }
        } else {
            HotReloadKind::SchemaChanged
        };

        match reload_kind {
            HotReloadKind::MarkupOnly => {
                if let Some(current_interp) = &mut interp {
                    let _ = current_interp.hot_reload(compiled.ir.clone());
                } else {
                    interp = Some(IrInterpreter::new(compiled.ir.clone()));
                }
                if output.is_verbose() {
                    if !output.is_quiet() {
                        println!("dev reload [markup-only] (build_hash=0x{build_hash:08X})");
                    }
                } else {
                    output.kelvac_event("markup", &code_summary, Some(reload_start.elapsed()));
                }
                if let Some(state) = &dev_state {
                    if let Some(updated) = &interp {
                        state.update_interpreter(updated.clone());
                    }
                    state.set_markup_dirty(true);
                    state.clear_diagnostics();
                    let ts = now_epoch_millis();
                    let manifest_has_stylesheets = last_asset_snapshot
                        .as_ref()
                        .is_some_and(|s| !s.stylesheets.is_empty());
                    if css_changed && (frontend_child.is_none() || !manifest_has_stylesheets) {
                        let stylesheets = last_asset_snapshot.as_ref().map(|s| &s.stylesheets);
                        let payload = css_update_payload(stylesheets, ts);
                        state.broadcast_sse("css-update", &payload);
                    }
                    state.broadcast_sse(
                        "soft-refresh",
                        &format!("{{\"build_hash\":{build_hash},\"timestamp\":{ts}}}"),
                    );
                }
                if asset_manifest_changed {
                    manifest_retries_left = MANIFEST_MAX_RETRIES;
                    handle_asset_manifest_update(
                        &config.config_dir,
                        &config.chunk_base,
                        &mut last_asset_snapshot,
                        &mut manifest_retry_at,
                        &mut manifest_retries_left,
                        dev_state.as_deref(),
                        &output,
                    );
                }
            }
            HotReloadKind::SchemaChanged => {
                let has_backend = config.dev.backend_cmd.is_some();
                if output.is_verbose() {
                    if !output.is_quiet() {
                        println!("dev reload [schema-changed] (build_hash=0x{build_hash:08X})");
                    }
                } else if has_backend {
                    let detail = if code_summary.is_empty() {
                        "rebuilding backend...".to_owned()
                    } else {
                        format!("{code_summary} (rebuilding backend...)")
                    };
                    output.kelvac_event("schema", &detail, None);
                }
                let rpc_meta = cached_discovered
                    .as_ref()
                    .map_or_default(|d| d.rpc_meta.clone());
                if let Err(err) =
                    run_configured_plugins(&config, &registry, &compiled, rpc_meta, false)
                {
                    output.kelvac_error(&err);
                    if let Some(state) = &dev_state {
                        state.set_diagnostics(vec![synthetic_diagnostic("E_PLUGIN", err)]);
                    }
                    continue;
                }

                if let Some(current_interp) = &mut interp {
                    let _ = current_interp.hot_reload(compiled.ir.clone());
                } else {
                    interp = Some(IrInterpreter::new(compiled.ir.clone()));
                }

                if let Some(state) = &dev_state {
                    if let Some(updated) = &interp {
                        state.update_interpreter(updated.clone());
                    }
                    state.set_compiled_build_hash(build_hash);
                }

                if let Some(cmd) = config.dev.backend_cmd.as_deref() {
                    backend_exit_reported = false;
                    if let Some(state) = &dev_state {
                        state.set_backend_ready(false);
                    }
                    if let Err(err) = start_or_restart_backend(
                        &mut backend_child,
                        cmd,
                        &config.config_dir,
                        backend_port,
                        &shutdown,
                        &output,
                    ) {
                        backend_exit_reported = true;
                        output.kelvac_error(&err);
                        if let Some(child) = &backend_child {
                            output.child_failure_logs("backend", &child.captured_logs());
                        }
                        if let Some(state) = &dev_state {
                            state.set_diagnostics(vec![synthetic_diagnostic("E_BACKEND", err)]);
                        }
                        continue;
                    }
                    if let Some(state) = &dev_state {
                        state.set_backend_ready(true);
                    }
                    output.kelvac_event("ready", "backend restarted", Some(reload_start.elapsed()));
                } else if !output.is_verbose() {
                    output.kelvac_event("schema", &code_summary, Some(reload_start.elapsed()));
                }

                if asset_manifest_changed
                    && let Ok(Some(snap)) =
                        read_frontend_asset_snapshot(&config.config_dir, &config.chunk_base)
                {
                    last_asset_snapshot = Some(snap);
                }

                if let Some(state) = &dev_state {
                    state.set_markup_dirty(false);
                    state.clear_diagnostics();
                    state.broadcast_sse("full-reload", &format!("{{\"build_hash\":{build_hash}}}"));
                }
            }
        }
    }

    if let Some(state) = &dev_state {
        state.set_backend_ready(false);
    }
    if let Some(mut child) = backend_child.take() {
        child.stop();
    }
    if let Some(mut child) = frontend_child.take() {
        child.stop();
    }
    ExitCode::SUCCESS
}

fn install_shutdown_handler() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let flag_clone = Arc::clone(&flag);
    let _ = thread::Builder::new()
        .name("kelvac-signal".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let notify = Arc::new(tokio::sync::Notify::new());
                let n1 = Arc::clone(&notify);
                tokio::spawn(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    n1.notify_one();
                });
                #[cfg(unix)]
                {
                    let n2 = Arc::clone(&notify);
                    if let Ok(mut sigterm) =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    {
                        tokio::spawn(async move {
                            let _ = sigterm.recv().await;
                            n2.notify_one();
                        });
                    }
                    let n3 = Arc::clone(&notify);
                    if let Ok(mut sighup) =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
                    {
                        tokio::spawn(async move {
                            let _ = sighup.recv().await;
                            n3.notify_one();
                        });
                    }
                }
                notify.notified().await;
                flag_clone.store(true, Ordering::Release);
            });
        });
    flag
}

fn compile_for_dev(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    run_plugins: bool,
    run_discovery: bool,
    cached_discovered: &mut Option<DiscoverOutput>,
) -> Result<CompileOutput, Vec<FrontendDiagnostic>> {
    if run_discovery {
        let (discovered, _, _, _) = run_discovery_phase(config, registry, true, false)
            .map_err(|err| vec![synthetic_diagnostic("E_DISCOVER", err)])?;
        *cached_discovered = discovered;
    }

    let output = compile_project(&config.compile_options(cached_discovered.as_ref()))?;

    write_manifest(config, &output).map_err(|err| vec![synthetic_diagnostic("E_IO", err)])?;

    if run_plugins {
        let rpc_meta = cached_discovered
            .as_ref()
            .map_or_default(|d| d.rpc_meta.clone());
        run_configured_plugins(config, registry, &output, rpc_meta, false)
            .map_err(|err| vec![synthetic_diagnostic("E_PLUGIN", err)])?;
    }

    Ok(output)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct FrontendAssetSnapshot {
    stylesheets: BTreeSet<String>,
    scripts: BTreeMap<String, String>,
}

fn frontend_asset_manifest_path(config_dir: &Path) -> Option<PathBuf> {
    ["web/dist/asset-manifest.json", "dist/asset-manifest.json"]
        .iter()
        .map(|rel| config_dir.join(rel))
        .find(|p| p.is_file())
}

fn frontend_asset_manifest_meta(config_dir: &Path) -> Option<(Option<SystemTime>, u64)> {
    let path = frontend_asset_manifest_path(config_dir)?;
    let meta = fs::metadata(&path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

fn read_frontend_asset_snapshot(
    config_dir: &Path,
    chunk_base: &str,
) -> Result<Option<FrontendAssetSnapshot>, ()> {
    let Some(path) = frontend_asset_manifest_path(config_dir) else {
        return Ok(None);
    };
    let text = fs::read_to_string(&path).map_err(|_| ())?;
    let val: serde_json::Value = serde_json::from_str(&text).map_err(|_| ())?;

    let mut stylesheets = BTreeSet::new();
    let mut push_sheet = |name: &str| {
        if name.is_empty() {
            return;
        }
        let href =
            if name.starts_with('/') || name.starts_with("http://") || name.starts_with("https://")
            {
                name.to_owned()
            } else {
                format!("{chunk_base}{name}")
            };
        stylesheets.insert(href);
    };

    if let Some(style) = val.get("style").and_then(serde_json::Value::as_str) {
        push_sheet(style);
    }
    if let Some(arr) = val.get("stylesheets").and_then(serde_json::Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_sheet(s);
            }
        }
    }
    if let Some(obj) = val
        .get("routeStylesheets")
        .and_then(serde_json::Value::as_object)
    {
        for list in obj.values() {
            if let Some(arr) = list.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push_sheet(s);
                    }
                }
            }
        }
    }

    let mut scripts = BTreeMap::new();
    for key in ["loader", "nav", "prefetch", "prefetchWorker", "prefetchSw"] {
        if let Some(s) = val.get(key).and_then(serde_json::Value::as_str)
            && !s.is_empty()
        {
            scripts.insert(key.to_owned(), s.to_owned());
        }
    }
    if let Some(entries) = val.get("entries").and_then(serde_json::Value::as_object) {
        for (key, value) in entries {
            if let Some(s) = value.as_str()
                && key != "style"
                && !is_css_path_str(s)
            {
                scripts.insert(format!("entry:{key}"), s.to_owned());
            }
        }
    }
    if let Some(chunks) = val.get("chunks").and_then(serde_json::Value::as_object) {
        for (key, value) in chunks {
            if let Some(s) = value.as_str()
                && !is_css_path_str(s)
            {
                scripts.insert(format!("chunk:{key}"), s.to_owned());
            }
        }
    }

    Ok(Some(FrontendAssetSnapshot {
        stylesheets,
        scripts,
    }))
}

fn is_css_path_str(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
}

fn css_update_payload(stylesheets: Option<&BTreeSet<String>>, ts: u128) -> String {
    let list: Vec<&str> = stylesheets
        .into_iter()
        .flat_map(|set| set.iter().map(String::as_str))
        .collect();
    serde_json::json!({
        "timestamp": ts,
        "stylesheets": list,
    })
    .to_string()
}

fn handle_asset_manifest_update(
    config_dir: &Path,
    chunk_base: &str,
    last_snapshot: &mut Option<FrontendAssetSnapshot>,
    retry_at: &mut Option<Instant>,
    retries_left: &mut u8,
    dev_state: Option<&DevState>,
    output: &DevOutput,
) {
    let next = match read_frontend_asset_snapshot(config_dir, chunk_base) {
        Ok(Some(snap)) => {
            *retry_at = None;
            *retries_left = 0;
            snap
        }
        Ok(None) => {
            *retry_at = None;
            *retries_left = 0;
            return;
        }
        Err(()) => {
            if *retries_left > 0 {
                *retries_left -= 1;
                *retry_at = Some(Instant::now() + MANIFEST_RETRY_DELAY);
            }
            return;
        }
    };

    let empty = FrontendAssetSnapshot::default();
    let prev = last_snapshot.as_ref().unwrap_or(&empty);
    let scripts_changed = prev.scripts != next.scripts;
    let stylesheets_changed = prev.stylesheets != next.stylesheets;

    if scripts_changed {
        *last_snapshot = Some(next);
        if output.is_verbose() {
            if !output.is_quiet() {
                println!("dev reload [asset-full-reload]");
            }
        } else {
            output.kelvac_event("assets", "scripts updated", None);
        }
        if let Some(state) = dev_state {
            state.broadcast_sse("full-reload", "{}");
        }
    } else if stylesheets_changed {
        let ts = now_epoch_millis();
        let payload = css_update_payload(Some(&next.stylesheets), ts);
        *last_snapshot = Some(next);
        if output.is_verbose() {
            if !output.is_quiet() {
                println!("dev reload [css-update]");
            }
        } else {
            output.kelvac_event("css", "stylesheets updated", None);
        }
        if let Some(state) = dev_state {
            state.broadcast_sse("css-update", &payload);
        }
    } else if last_snapshot.is_none() {
        *last_snapshot = Some(next);
    }
}

fn synthetic_diagnostic(code: &str, message: String) -> FrontendDiagnostic {
    FrontendDiagnostic {
        file: String::new(),
        line: 1,
        column: 1,
        code: code.to_owned(),
        message,
        level: DiagnosticLevel::Error,
        span_start: None,
        span_end: None,
        source_line: None,
        help: None,
    }
}

#[derive(Debug)]
struct ManagedChild {
    label: &'static str,
    child: Child,
    stdin: Option<ChildStdin>,
    buffer: Option<Arc<Mutex<VecDeque<String>>>>,
    forward_logs: Arc<AtomicBool>,
    stopped: bool,
}

impl ManagedChild {
    fn spawn(
        label: &'static str,
        cmd: &[String],
        cwd: &Path,
        extra_env: &[(&str, String)],
        output: &Arc<DevOutput>,
    ) -> Result<Self, String> {
        let Some((program, args)) = cmd.split_first() else {
            return Err(format!("{label} command is empty"));
        };
        let mut command = Command::new(program);
        command.args(args).current_dir(cwd).stdin(Stdio::piped());
        if !output.is_verbose() {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        #[cfg(unix)]
        command.process_group(0);
        for (key, val) in extra_env {
            command.env(key, val);
        }
        let mut child = command
            .spawn()
            .map_err(|err| format!("failed to spawn {label} command `{program}`: {err}"))?;
        let stdin = child.stdin.take();
        let forward_logs = Arc::new(AtomicBool::new(false));
        let buffer = if output.is_verbose() {
            if !output.is_quiet() {
                println!(
                    "dev spawned {label} (pid={}): {}",
                    child.id(),
                    cmd.join(" ")
                );
            }
            None
        } else {
            let buf = Arc::new(Mutex::new(VecDeque::with_capacity(CHILD_LOG_BUFFER_LINES)));
            if let Some(stdout) = child.stdout.take() {
                spawn_pipe_reader(
                    label,
                    stdout,
                    false,
                    Arc::clone(&buf),
                    Arc::clone(&forward_logs),
                    Arc::clone(output),
                );
            }
            if let Some(stderr) = child.stderr.take() {
                spawn_pipe_reader(
                    label,
                    stderr,
                    true,
                    Arc::clone(&buf),
                    Arc::clone(&forward_logs),
                    Arc::clone(output),
                );
            }
            Some(buf)
        };
        Ok(Self {
            label,
            child,
            stdin,
            buffer,
            forward_logs,
            stopped: false,
        })
    }

    fn enable_log_forwarding(&self) {
        self.forward_logs.store(true, Ordering::Release);
    }

    fn captured_logs(&self) -> Vec<String> {
        self.buffer
            .as_ref()
            .and_then(|buf| buf.lock().ok())
            .map_or_default(|guard| guard.iter().cloned().collect())
    }

    fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.stdin.take();
        #[cfg(unix)]
        {
            let pgid = format!("-{}", self.child.id());
            let _ = Command::new("kill")
                .args(["-TERM", "--", &pgid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < deadline {
                let child_done = matches!(self.child.try_wait(), Ok(Some(_)) | Err(_));
                if child_done && !process_group_alive(&pgid) {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = Command::new("kill")
                .args(["-KILL", "--", &pgid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
fn process_group_alive(pgid: &str) -> bool {
    Command::new("kill")
        .args(["-0", "--", pgid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        self.stop();
    }
}

fn is_port_available(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_err()
        && TcpListener::bind(addr).is_ok()
}

fn wait_for_port_release(port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if is_port_available(port) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    label: &'static str,
    pipe: R,
    is_stderr: bool,
    buffer: Arc<Mutex<VecDeque<String>>>,
    forward_logs: Arc<AtomicBool>,
    output: Arc<DevOutput>,
) {
    let stream_name = if is_stderr { "err" } else { "out" };
    let _ = thread::Builder::new()
        .name(format!("kelvac-{label}-{stream_name}"))
        .spawn(move || {
            let reader = BufReader::new(pipe);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if let Ok(mut guard) = buffer.lock() {
                    if guard.len() >= CHILD_LOG_BUFFER_LINES {
                        guard.pop_front();
                    }
                    guard.push_back(line.clone());
                }
                if forward_logs.load(Ordering::Acquire) {
                    output.server_line(&line, is_stderr);
                }
            }
        });
}

fn spawn_backend(
    cmd: &[String],
    cwd: &Path,
    backend_port: u16,
    output: &Arc<DevOutput>,
) -> Result<ManagedChild, String> {
    let env_vars = [
        ("KELVA_DEV_PROXY", "1".to_owned()),
        ("KELVA_DEV_STDIN_SHUTDOWN", "1".to_owned()),
        ("PORT", backend_port.to_string()),
    ];
    ManagedChild::spawn("backend", cmd, cwd, &env_vars, output)
}

fn start_or_restart_backend(
    backend_child: &mut Option<ManagedChild>,
    cmd: &[String],
    cwd: &Path,
    backend_port: u16,
    shutdown: &AtomicBool,
    output: &Arc<DevOutput>,
) -> Result<(), String> {
    if let Some(mut previous) = backend_child.take() {
        previous.stop();
        wait_for_port_release(backend_port, Duration::from_secs(2));
    }
    if !is_port_available(backend_port) {
        return Err(format!(
            "backend port 127.0.0.1:{backend_port} is already in use; stop the existing process or pass --backend-port"
        ));
    }
    let child = spawn_backend(cmd, cwd, backend_port, output)?;
    *backend_child = Some(child);
    wait_for_backend_ready(
        backend_port,
        backend_child,
        BACKEND_READY_TIMEOUT,
        shutdown,
        output,
    )
}

fn wait_for_backend_ready(
    backend_port: u16,
    backend_child: &mut Option<ManagedChild>,
    timeout: Duration,
    shutdown: &AtomicBool,
    output: &Arc<DevOutput>,
) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], backend_port));
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        if shutdown.load(Ordering::Acquire) {
            return Err("interrupted while waiting for backend".to_owned());
        }
        if let Some(child) = backend_child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            thread::sleep(Duration::from_millis(30));
            return Err(format!(
                "{} process exited prematurely with status {status}",
                child.label
            ));
        }

        if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
            if let Some(child) = backend_child.as_ref() {
                child.enable_log_forwarding();
            }
            if output.is_verbose() && !output.is_quiet() {
                println!("dev backend ready on http://127.0.0.1:{backend_port}");
            }
            return Ok(());
        }

        thread::sleep(Duration::from_millis(100));
    }

    Err(format!(
        "timed out waiting for backend on 127.0.0.1:{backend_port}"
    ))
}

fn now_epoch_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

#[derive(Debug, Default)]
struct WatchBatch {
    code_paths: Vec<PathBuf>,
    css_paths: Vec<PathBuf>,
    action_paths: Vec<PathBuf>,
    backend_paths: Vec<PathBuf>,
    config_changed: bool,
    asset_manifest_changed: bool,
}

impl WatchBatch {
    fn is_empty(&self) -> bool {
        self.code_paths.is_empty()
            && self.css_paths.is_empty()
            && self.action_paths.is_empty()
            && self.backend_paths.is_empty()
            && !self.config_changed
            && !self.asset_manifest_changed
    }

    fn normalize(&mut self) {
        self.code_paths.sort();
        self.code_paths.dedup();
        self.css_paths.sort();
        self.css_paths.dedup();
        self.action_paths.sort();
        self.action_paths.dedup();
        self.backend_paths.sort();
        self.backend_paths.dedup();
    }
}

enum FileWatcher {
    Notify(Box<NotifyWatcher>),
    Poll {
        interval: Duration,
        last_snapshot: WatchSnapshot,
        last_manifest_meta: Option<(Option<SystemTime>, u64)>,
    },
}

fn create_file_watcher(
    poll_ms: Option<NonZeroU64>,
    config_path: &Path,
    config: &KelvaConfig,
    watched_extra: &[PathBuf],
    output: &DevOutput,
) -> FileWatcher {
    if let Some(ms) = poll_ms {
        return FileWatcher::Poll {
            interval: Duration::from_millis(ms.get()),
            last_snapshot: take_watch_snapshot(config_path, config, watched_extra),
            last_manifest_meta: frontend_asset_manifest_meta(&config.config_dir),
        };
    }

    match NotifyWatcher::new(config_path, config, watched_extra) {
        Ok(watcher) => FileWatcher::Notify(Box::new(watcher)),
        Err(err) => {
            output.kelvac_warn(&format!(
                "file event watcher failed ({err}); falling back to {DEFAULT_POLL_MS}ms polling"
            ));
            FileWatcher::Poll {
                interval: Duration::from_millis(DEFAULT_POLL_MS),
                last_snapshot: take_watch_snapshot(config_path, config, watched_extra),
                last_manifest_meta: frontend_asset_manifest_meta(&config.config_dir),
            }
        }
    }
}

impl FileWatcher {
    fn sync(&mut self, config_path: &Path, config: &KelvaConfig, watched_extra: &[PathBuf]) {
        if let Self::Notify(notify_watcher) = self {
            notify_watcher.sync(config_path, config, watched_extra);
        }
    }

    fn wait_for_changes(
        &mut self,
        timeout: Duration,
        config_path: &Path,
        config: &KelvaConfig,
        watched_extra: &[PathBuf],
    ) -> Option<WatchBatch> {
        match self {
            Self::Notify(notify_watcher) => {
                notify_watcher.wait_for_changes(timeout, config_path, config, watched_extra)
            }
            Self::Poll {
                interval,
                last_snapshot,
                last_manifest_meta,
            } => {
                thread::sleep((*interval).min(timeout));
                let next_snapshot = take_watch_snapshot(config_path, config, watched_extra);
                let next_manifest_meta = frontend_asset_manifest_meta(&config.config_dir);
                let asset_manifest_changed = next_manifest_meta != *last_manifest_meta;
                *last_manifest_meta = next_manifest_meta;

                if next_snapshot == *last_snapshot && !asset_manifest_changed {
                    return None;
                }

                let canon_config = normalize_path(config_path);
                let code_paths = diff_stamp_paths(&last_snapshot.code, &next_snapshot.code);
                let css_paths = diff_stamp_paths(&last_snapshot.css, &next_snapshot.css);
                let action_paths = diff_stamp_paths(&last_snapshot.actions, &next_snapshot.actions);
                let backend_paths =
                    diff_stamp_paths(&last_snapshot.backend, &next_snapshot.backend);
                let config_changed = code_paths
                    .iter()
                    .any(|p| p == config_path || normalize_path(p) == canon_config);
                *last_snapshot = next_snapshot;

                let mut batch = WatchBatch {
                    code_paths,
                    css_paths,
                    action_paths,
                    backend_paths,
                    config_changed,
                    asset_manifest_changed,
                };
                batch.normalize();
                if batch.is_empty() { None } else { Some(batch) }
            }
        }
    }
}

struct NotifyWatcher {
    watcher: RecommendedWatcher,
    rx: mpsc::Receiver<notify::Result<Event>>,
    watched: BTreeMap<PathBuf, RecursiveMode>,
    classifier: WatchClassifier,
}

impl NotifyWatcher {
    fn new(
        config_path: &Path,
        config: &KelvaConfig,
        watched_extra: &[PathBuf],
    ) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let watcher = RecommendedWatcher::new(
            move |res| {
                let _ = tx.send(res);
            },
            NotifyConfig::default(),
        )?;
        let classifier = WatchClassifier::new(config_path, config, watched_extra);
        let mut instance = Self {
            watcher,
            rx,
            watched: BTreeMap::new(),
            classifier,
        };
        instance.sync(config_path, config, watched_extra);
        Ok(instance)
    }

    fn sync(&mut self, config_path: &Path, config: &KelvaConfig, watched_extra: &[PathBuf]) {
        self.classifier = WatchClassifier::new(config_path, config, watched_extra);
        let desired = collect_desired_watches(config_path, config, watched_extra);

        let to_remove: Vec<PathBuf> = self
            .watched
            .iter()
            .filter(|(path, mode)| desired.get(*path) != Some(*mode))
            .map(|(path, _)| path.clone())
            .collect();
        for path in to_remove {
            let _ = self.watcher.unwatch(&path);
            self.watched.remove(&path);
        }

        for (path, mode) in desired {
            if self.watched.get(&path) == Some(&mode) {
                continue;
            }
            if self.watcher.watch(&path, mode).is_ok() {
                self.watched.insert(path, mode);
            }
        }
    }

    fn wait_for_changes(
        &mut self,
        timeout: Duration,
        config_path: &Path,
        config: &KelvaConfig,
        watched_extra: &[PathBuf],
    ) -> Option<WatchBatch> {
        let first = match self.rx.recv_timeout(timeout) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                return None;
            }
        };

        let mut events = vec![first];
        let deadline = Instant::now() + WATCH_DEBOUNCE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(ev) => events.push(ev),
                Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }

        let mut batch = WatchBatch::default();
        let mut needs_resync = false;
        for event in events.into_iter().flatten() {
            if matches!(event.kind, EventKind::Access(_)) {
                continue;
            }
            for path in &event.paths {
                self.classifier
                    .classify_path(path, &mut batch, &mut needs_resync);
            }
        }

        if needs_resync {
            let missing_dist_now_exists = self
                .classifier
                .manifest_dirs
                .iter()
                .any(|dir| dir.is_dir() && !self.watched.contains_key(dir));
            if missing_dist_now_exists {
                self.sync(config_path, config, watched_extra);
                if frontend_asset_manifest_path(&config.config_dir).is_some() {
                    batch.asset_manifest_changed = true;
                }
            }
        }

        batch.normalize();
        if batch.is_empty() { None } else { Some(batch) }
    }
}

struct WatchClassifier {
    config_dir: PathBuf,
    config_path: PathBuf,
    tsconfig: Option<PathBuf>,
    entry: PathBuf,
    entry_parent: Option<PathBuf>,
    skip_out: PathBuf,
    skip_client_out: Option<PathBuf>,
    action_files: HashSet<PathBuf>,
    action_dirs: Vec<PathBuf>,
    css_roots: Vec<PathBuf>,
    backend_roots: Vec<PathBuf>,
    watched_extra: HashSet<PathBuf>,
    manifest_paths: [PathBuf; 2],
    manifest_dirs: [PathBuf; 2],
}

impl WatchClassifier {
    fn new(config_path: &Path, config: &KelvaConfig, watched_extra: &[PathBuf]) -> Self {
        let config_dir = normalize_path(&config.config_dir);
        let entry = normalize_path(&config.entry);
        let entry_parent = entry
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf);

        let mut action_files = HashSet::new();
        let mut action_dirs = Vec::new();
        for action in &config.actions {
            let norm = normalize_path(action);
            if norm.is_dir() {
                action_dirs.push(norm);
            } else {
                action_files.insert(norm);
            }
        }

        let css_roots = config
            .dev
            .css_watch
            .iter()
            .map(|p| normalize_path(p))
            .collect();
        let backend_roots = resolve_backend_roots(config)
            .iter()
            .map(|p| normalize_path(p))
            .collect();
        let watched_extra_set = watched_extra.iter().map(|p| normalize_path(p)).collect();

        let web_dist = normalize_path(&config.config_dir.join("web/dist"));
        let root_dist = normalize_path(&config.config_dir.join("dist"));
        let manifest_paths = [
            web_dist.join("asset-manifest.json"),
            root_dist.join("asset-manifest.json"),
        ];

        Self {
            config_dir,
            config_path: normalize_path(config_path),
            tsconfig: config.tsconfig.as_deref().map(normalize_path),
            entry,
            entry_parent,
            skip_out: normalize_path(&config.out_dir),
            skip_client_out: config.actions_client_out.as_deref().map(normalize_path),
            action_files,
            action_dirs,
            css_roots,
            backend_roots,
            watched_extra: watched_extra_set,
            manifest_paths,
            manifest_dirs: [web_dist, root_dist],
        }
    }

    fn classify_path(&self, raw_path: &Path, batch: &mut WatchBatch, needs_resync: &mut bool) {
        let path = normalize_path(raw_path);

        if self.manifest_paths.iter().any(|m| m == &path) {
            batch.asset_manifest_changed = true;
            return;
        }

        if self
            .manifest_dirs
            .iter()
            .any(|d| d == &path || d.parent() == Some(path.as_path()))
        {
            *needs_resync = true;
        }

        if path.starts_with(&self.skip_out) {
            return;
        }
        if self.skip_client_out.as_deref() == Some(path.as_path()) {
            return;
        }
        if is_ignored_watch_path(&path, &self.config_dir) {
            return;
        }
        if path.is_dir() {
            return;
        }

        if path == self.config_path {
            batch.config_changed = true;
            batch.code_paths.push(path);
            return;
        }
        if self.tsconfig.as_deref() == Some(path.as_path()) {
            batch.code_paths.push(path);
            return;
        }
        if self.action_files.contains(&path) || self.action_dirs.iter().any(|d| path.starts_with(d))
        {
            batch.action_paths.push(path);
            return;
        }
        if self
            .backend_roots
            .iter()
            .any(|r| path == *r || path.starts_with(r))
        {
            batch.backend_paths.push(path);
            return;
        }
        if is_css_file(&path)
            && self
                .css_roots
                .iter()
                .any(|r| path == *r || path.starts_with(r))
        {
            batch.css_paths.push(path);
            return;
        }

        let in_entry = path == self.entry
            || path.starts_with(&self.entry)
            || self
                .entry_parent
                .as_deref()
                .is_some_and(|p| path.starts_with(p));
        if in_entry {
            if is_css_file(&path) {
                batch.css_paths.push(path);
            } else if path == self.entry || is_watched_source(&path) {
                batch.code_paths.push(path);
            }
            return;
        }

        if self.watched_extra.contains(&path) {
            if is_css_file(&path) {
                batch.css_paths.push(path);
            } else {
                batch.code_paths.push(path);
            }
        }
    }
}

fn collect_desired_watches(
    config_path: &Path,
    config: &KelvaConfig,
    watched_extra: &[PathBuf],
) -> BTreeMap<PathBuf, RecursiveMode> {
    let mut desired: BTreeMap<PathBuf, RecursiveMode> = BTreeMap::new();
    let mut add = |path: PathBuf, mode: RecursiveMode| {
        if !path.exists() {
            return;
        }
        let norm = normalize_path(&path);
        desired
            .entry(norm)
            .and_modify(|existing| {
                if mode == RecursiveMode::Recursive {
                    *existing = RecursiveMode::Recursive;
                }
            })
            .or_insert(mode);
    };

    let norm_config = normalize_path(config_path);
    if let Some(parent) = norm_config.parent() {
        add(parent.to_path_buf(), RecursiveMode::NonRecursive);
    }
    if let Some(tsconfig) = &config.tsconfig {
        let norm = normalize_path(tsconfig);
        if let Some(parent) = norm.parent() {
            add(parent.to_path_buf(), RecursiveMode::NonRecursive);
        }
    }

    let norm_entry = normalize_path(&config.entry);
    if norm_entry.is_dir() {
        add(norm_entry.clone(), RecursiveMode::Recursive);
    }
    if let Some(parent) = norm_entry.parent()
        && !parent.as_os_str().is_empty()
    {
        add(parent.to_path_buf(), RecursiveMode::Recursive);
    }

    for action in &config.actions {
        let norm = normalize_path(action);
        if norm.is_dir() {
            add(norm, RecursiveMode::Recursive);
        } else if let Some(parent) = norm.parent() {
            add(parent.to_path_buf(), RecursiveMode::NonRecursive);
        }
    }

    for css_root in &config.dev.css_watch {
        let norm = normalize_path(css_root);
        if norm.is_dir() {
            add(norm, RecursiveMode::Recursive);
        } else if let Some(parent) = norm.parent() {
            add(parent.to_path_buf(), RecursiveMode::NonRecursive);
        }
    }

    for backend_root in resolve_backend_roots(config) {
        let norm = normalize_path(&backend_root);
        if norm.is_dir() {
            add(norm, RecursiveMode::Recursive);
        } else if let Some(parent) = norm.parent() {
            add(parent.to_path_buf(), RecursiveMode::NonRecursive);
        }
    }

    for extra in watched_extra {
        let norm = normalize_path(extra);
        if norm.is_dir() {
            add(norm, RecursiveMode::Recursive);
        } else if let Some(parent) = norm.parent() {
            add(parent.to_path_buf(), RecursiveMode::NonRecursive);
        }
    }

    let norm_config_dir = normalize_path(&config.config_dir);
    for rel in ["web/dist", "dist"] {
        let dist_dir = norm_config_dir.join(rel);
        if dist_dir.is_dir() {
            add(dist_dir, RecursiveMode::NonRecursive);
        } else {
            let mut cur = dist_dir.parent();
            while let Some(ancestor) = cur {
                if ancestor.is_dir() {
                    add(ancestor.to_path_buf(), RecursiveMode::NonRecursive);
                    break;
                }
                if ancestor == norm_config_dir {
                    break;
                }
                cur = ancestor.parent();
            }
        }
    }

    let recursive_roots: Vec<PathBuf> = desired
        .iter()
        .filter(|(_, mode)| **mode == RecursiveMode::Recursive)
        .map(|(path, _)| path.clone())
        .collect();
    desired.retain(|path, _| {
        !recursive_roots
            .iter()
            .any(|root| path != root && path.starts_with(root))
    });
    desired
}

fn normalize_path(path: &Path) -> PathBuf {
    if path.exists() {
        return canonical_or_self(path);
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists() {
            let mut base = canonical_or_self(parent);
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cur = parent;
    }
    canonical_or_self(path)
}

fn is_ignored_watch_path(path: &Path, config_dir: &Path) -> bool {
    if let Ok(rel) = path.strip_prefix(config_dir) {
        for comp in rel.components() {
            if let Component::Normal(part) = comp {
                let name = part.to_string_lossy();
                if name.starts_with('.')
                    || name == "target"
                    || name == "node_modules"
                    || name == "dist"
                {
                    return true;
                }
            }
        }
        return false;
    }
    if path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
    {
        return true;
    }
    for comp in path.components() {
        if let Component::Normal(part) = comp {
            let name = part.to_string_lossy();
            if name == "target" || name == "node_modules" || name == "dist" {
                return true;
            }
        }
    }
    false
}

fn resolve_backend_roots(config: &KelvaConfig) -> Vec<PathBuf> {
    if !config.dev.backend_watch.is_empty() {
        config.dev.backend_watch.clone()
    } else if config.dev.backend_cmd.is_some() {
        let mut defaults = Vec::new();
        let server_src = config.config_dir.join("server/src");
        if server_src.exists() {
            defaults.push(server_src);
        }
        let server_cargo = config.config_dir.join("server/Cargo.toml");
        if server_cargo.exists() {
            defaults.push(server_cargo);
        }
        defaults
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WatchSnapshot {
    code: Vec<FileStamp>,
    css: Vec<FileStamp>,
    actions: Vec<FileStamp>,
    backend: Vec<FileStamp>,
}

fn collect_manifest_source_files(config_dir: &Path, output: &CompileOutput) -> Vec<PathBuf> {
    let resolve = |raw: &str| {
        let p = PathBuf::from(raw);
        let full = if p.is_absolute() {
            p
        } else {
            config_dir.join(p)
        };
        canonical_or_self(&full)
    };
    let mut files = Vec::new();
    for entry in &output.manifest.entries {
        files.push(resolve(&entry.source_file));
    }
    for route in &output.manifest.routes {
        files.push(resolve(&route.source_file));
        for lf in &route.layout_files {
            files.push(resolve(lf));
        }
        for cf in &route.component_files {
            files.push(resolve(cf));
        }
    }
    for rpc in &output.ir.rpcs {
        files.push(resolve(&rpc.source_file));
    }
    files.sort();
    files.dedup();
    files
}

fn take_watch_snapshot(
    config_path: &Path,
    config: &KelvaConfig,
    extra_files: &[PathBuf],
) -> WatchSnapshot {
    let mut code = Vec::new();
    let mut css = Vec::new();
    let mut actions = Vec::new();
    let mut backend = Vec::new();

    let skip_out = canonical_or_self(&config.out_dir);
    let skip_client_out = config.actions_client_out.as_deref().map(canonical_or_self);
    let action_canon_set: HashSet<PathBuf> = config
        .actions
        .iter()
        .map(|p| canonical_or_self(p))
        .collect();

    record_file_stamp(config_path, &mut code);
    if let Some(tsconfig) = &config.tsconfig {
        record_file_stamp(tsconfig, &mut code);
    }
    for action_src in &config.actions {
        record_file_stamp(action_src, &mut actions);
    }

    let mut visited_dirs = HashSet::new();
    collect_dir_stamps(
        &config.entry,
        &skip_out,
        skip_client_out.as_deref(),
        &mut visited_dirs,
        Some(&mut code),
        &mut css,
    );
    if let Some(parent) = config.entry.parent()
        && !parent.as_os_str().is_empty()
    {
        collect_dir_stamps(
            parent,
            &skip_out,
            skip_client_out.as_deref(),
            &mut visited_dirs,
            Some(&mut code),
            &mut css,
        );
    }

    let mut visited_css_dirs = HashSet::new();
    for css_root in &config.dev.css_watch {
        collect_dir_stamps(
            css_root,
            &skip_out,
            None,
            &mut visited_css_dirs,
            None,
            &mut css,
        );
    }

    let backend_roots = resolve_backend_roots(config);
    let mut visited_backend_dirs = HashSet::new();
    for root in &backend_roots {
        collect_backend_stamps(
            root,
            &skip_out,
            &action_canon_set,
            &mut visited_backend_dirs,
            &mut backend,
        );
    }

    for extra in extra_files {
        if skip_client_out.as_deref() == Some(extra.as_path()) || action_canon_set.contains(extra) {
            continue;
        }
        if is_css_file(extra) {
            record_file_stamp(extra, &mut css);
        } else {
            record_file_stamp(extra, &mut code);
        }
    }

    normalize_stamps(&mut code);
    normalize_stamps(&mut css);
    normalize_stamps(&mut actions);
    normalize_stamps(&mut backend);

    WatchSnapshot {
        code,
        css,
        actions,
        backend,
    }
}

fn normalize_stamps(stamps: &mut Vec<FileStamp>) {
    stamps.sort_by(|a, b| a.path.cmp(&b.path));
    stamps.dedup_by(|a, b| a.path == b.path);
}

fn record_file_stamp(path: &Path, out: &mut Vec<FileStamp>) {
    if let Ok(meta) = fs::metadata(path) {
        out.push(FileStamp {
            path: path.to_path_buf(),
            modified: meta.modified().ok(),
            len: meta.len(),
        });
    }
}

fn collect_backend_stamps(
    path: &Path,
    skip_dir: &Path,
    skip_files: &HashSet<PathBuf>,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<FileStamp>,
) {
    if path.is_file() {
        let canon = canonical_or_self(path);
        if !skip_files.contains(&canon) {
            record_file_stamp(path, out);
        }
        return;
    }
    let canon_dir = canonical_or_self(path);
    if canon_dir == skip_dir || !visited_dirs.insert(canon_dir.clone()) {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if name == "target" || name == "node_modules" || name == "dist" {
                continue;
            }
            collect_backend_stamps(&p, skip_dir, skip_files, visited_dirs, out);
        } else if !skip_files.contains(&canon_dir.join(&name)) {
            record_file_stamp(&p, out);
        }
    }
}

fn collect_dir_stamps(
    path: &Path,
    skip_dir: &Path,
    skip_file: Option<&Path>,
    visited_dirs: &mut HashSet<PathBuf>,
    mut code_out: Option<&mut Vec<FileStamp>>,
    css_out: &mut Vec<FileStamp>,
) {
    if path.is_file() {
        let canon = canonical_or_self(path);
        if skip_file != Some(canon.as_path()) {
            if is_css_file(path) {
                record_file_stamp(path, css_out);
            } else if let Some(out) = code_out {
                record_file_stamp(path, out);
            }
        }
        return;
    }
    let canon_dir = canonical_or_self(path);
    if canon_dir == skip_dir || !visited_dirs.insert(canon_dir.clone()) {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if name == "node_modules" || name == "target" || name == "dist" {
                continue;
            }
            collect_dir_stamps(
                &p,
                skip_dir,
                skip_file,
                visited_dirs,
                code_out.as_deref_mut(),
                css_out,
            );
        } else if is_css_file(&p) {
            record_file_stamp(&p, css_out);
        } else if let Some(out) = code_out.as_mut()
            && is_watched_source(&p)
            && skip_file.is_none_or(|sf| sf != canon_dir.join(&name))
        {
            record_file_stamp(&p, out);
        }
    }
}

fn is_watched_source(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ts" | "tsx" | "mdx" | "mts" | "cts" | "js" | "jsx"
            )
        })
}

fn is_css_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
}

fn diff_stamp_paths(before: &[FileStamp], after: &[FileStamp]) -> Vec<PathBuf> {
    let before_map: HashMap<&Path, (Option<SystemTime>, u64)> = before
        .iter()
        .map(|s| (s.path.as_path(), (s.modified, s.len)))
        .collect();
    let after_map: HashMap<&Path, (Option<SystemTime>, u64)> = after
        .iter()
        .map(|s| (s.path.as_path(), (s.modified, s.len)))
        .collect();

    let mut paths = Vec::new();
    for (path, stamp) in &after_map {
        if before_map.get(path) != Some(stamp) {
            paths.push((*path).to_path_buf());
        }
    }
    for path in before_map.keys() {
        if !after_map.contains_key(path) {
            paths.push((*path).to_path_buf());
        }
    }
    paths.sort();
    paths
}

fn format_changed_paths(paths: &[PathBuf], config_dir: &Path) -> String {
    let Some(first) = paths.first() else {
        return String::new();
    };
    let display = display_rel_path(first, config_dir);
    if paths.len() == 1 {
        display
    } else {
        format!("{display} (+{} more)", paths.len() - 1)
    }
}

fn display_rel_path(path: &Path, config_dir: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(config_dir) {
        return rel.display().to_string();
    }
    let canon_dir = canonical_or_self(config_dir);
    let canon_path = canonical_or_self(path);
    if let Ok(rel) = canon_path.strip_prefix(&canon_dir) {
        return rel.display().to_string();
    }
    path.display().to_string()
}
