use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::config::InspectBudgetsConfig;
use crate::inspect::record::{
    DiffReport, FlightRecord, LongTaskEntry, PhaseSummary, evaluate_budget_rows,
};

pub fn format_terminal_report(record: &FlightRecord) -> String {
    format_terminal_report_with_budgets(record, None)
}

pub fn format_terminal_report_with_budgets(
    record: &FlightRecord,
    checked_budgets: Option<&InspectBudgetsConfig>,
) -> String {
    let mut out = String::with_capacity(4096);

    let _ = writeln!(out, "kelvac inspect  {}", record.url);
    let _ = writeln!(
        out,
        "Profile         {} ({} ms RTT, {} down, {} up, {}x CPU)  {}x{}",
        record.profile.name,
        record.profile.rtt_ms,
        format_kbps(record.profile.down_kbps),
        format_kbps(record.profile.up_kbps),
        format_cpu(record.profile.cpu_rate),
        record.profile.viewport_width,
        record.profile.viewport_height
    );

    let mut manifest_parts = Vec::new();
    if let Some(km) = &record.manifests.kelva_manifest {
        manifest_parts.push(km.clone());
    }
    if let Some(am) = &record.manifests.asset_manifest {
        manifest_parts.push(am.clone());
    }
    if !manifest_parts.is_empty() {
        let hash_suffix = record
            .manifests
            .build_hash
            .map_or_else(String::new, |h| format!(" (build {h:x})"));
        let _ = writeln!(
            out,
            "Manifests       {}{}",
            manifest_parts.join(", "),
            hash_suffix
        );
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "VITALS & MAIN THREAD");
    let ttfb_extra = build_ttfb_extra(record);
    let _ = writeln!(
        out,
        "  TTFB          {:>8}{}",
        format_opt_ms(record.vitals.ttfb_ms),
        ttfb_extra
    );
    let _ = writeln!(
        out,
        "  FP / FCP      {} / {}",
        format_opt_ms(record.vitals.fp_ms),
        format_opt_ms(record.vitals.fcp_ms)
    );
    let lcp_sel = record
        .vitals
        .lcp_selector
        .as_deref()
        .map_or_else(String::new, |s| format!("   {s}"));
    let _ = writeln!(
        out,
        "  LCP           {:>8}{}",
        format_opt_ms(record.vitals.lcp_ms),
        lcp_sel
    );

    let cls_detail = record
        .vitals
        .layout_shifts
        .iter()
        .filter(|s| !s.had_recent_input && s.value > 0.0)
        .max_by(|a, b| a.value.total_cmp(&b.value))
        .map_or_else(String::new, |s| {
            let sel = s.selectors.first().map_or("element", String::as_str);
            let px = s
                .shift_px
                .map_or_else(String::new, |dy| format!(" shifted {dy:+.0}px"));
            format!("   {sel}{px} at {:.1} ms", s.ts_ms)
        });
    let _ = writeln!(
        out,
        "  CLS           {:>8.3}{}",
        normalize_zero(record.vitals.cls),
        cls_detail
    );

    let tbt_detail = if record.vitals.long_tasks.is_empty() {
        String::new()
    } else {
        let worst = record
            .vitals
            .long_tasks
            .iter()
            .max_by(|a, b| a.duration_ms.total_cmp(&b.duration_ms));
        let count = record.vitals.long_tasks.len();
        let plural = if count == 1 { "" } else { "s" };
        if let Some(w) = worst {
            let loc = format_long_task_location(w);
            format!(
                "   {count} task{plural} > 50 ms ({:.1} ms at {:.1} ms{loc})",
                w.duration_ms, w.ts_ms
            )
        } else {
            format!("   {count} task{plural} > 50 ms")
        }
    };
    let _ = writeln!(
        out,
        "  TBT           {:>8}{}",
        format_ms(record.vitals.tbt_ms),
        tbt_detail
    );
    if let Some(inp) = record.vitals.inp_ms {
        let _ = writeln!(out, "  INP           {:>8}", format_ms(inp));
    }
    let _ = writeln!(
        out,
        "  Console/CSP   {} errors, {} warnings, {} CSP reports",
        record.console.errors.len(),
        record.console.warnings.len(),
        record.console.csp_violations.len()
    );

    let _ = writeln!(out);
    let _ = writeln!(out, "PHASE TRAFFIC");
    let _ = writeln!(
        out,
        "  {:<30} {:>11} {:>10} {:>12} {:>11} {:>8} {:>9}",
        "Phase", "Origin reqs", "Cache/SW", "Wire bytes", "Raw bytes", "Ext JS", "JS used"
    );
    write_phase_row(&mut out, "1. Navigation -> FCP", &record.phases.pre_fcp);
    write_phase_row(
        &mut out,
        "2. FCP -> window.load",
        &record.phases.fcp_to_load,
    );
    write_phase_row(&mut out, "3. Post-load idle", &record.phases.post_load_idle);
    for (idx, step) in record.phases.steps.iter().enumerate() {
        let label = format!("{}. {}", idx + 4, truncate(&step.step, 26));
        write_phase_row(&mut out, &label, &step.summary);
    }
    write_phase_row(&mut out, "Total", &record.phases.total);

    let _ = writeln!(out);
    let _ = writeln!(out, "TIMELINE");
    for ev in &record.timeline {
        if let Some(detail) = &ev.detail {
            let _ = writeln!(out, "  [{:>7.1} ms] {} {}", ev.ts_ms, ev.label, detail);
        } else {
            let _ = writeln!(out, "  [{:>7.1} ms] {}", ev.ts_ms, ev.label);
        }
        if let Some(init) = &ev.initiator {
            let mut why = init.kind.clone();
            if let Some(u) = &init.url {
                let _ = write!(why, " {u}");
                if let Some(line) = init.line {
                    let _ = write!(why, ":{line}");
                    if let Some(col) = init.column {
                        let _ = write!(why, ":{col}");
                    }
                }
            }
            if let Some(note) = &init.note {
                let _ = write!(why, " ({note})");
            }
            let _ = writeln!(out, "              why: {why}");
        }
        if let Some(kv) = &ev.kelva {
            let mut line = kv.kind.clone();
            if let Some(trigger) = &kv.trigger {
                let _ = write!(line, " ({trigger})");
            }
            if let Some(src) = &kv.source_file {
                let _ = write!(line, " in {src}");
            }
            if let Some(mount) = &kv.mount_attr {
                let _ = write!(line, " ([data-kv-mount=\"{mount}\"])");
            }
            if let Some(slot) = &kv.slot_id {
                let _ = write!(line, " ([data-kv-slot=\"{slot}\"])");
            }
            let _ = writeln!(out, "              kelva: {line}");
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "RESOURCES & DUPLICATES");
    let _ = writeln!(
        out,
        "  Unique URLs: {} | Duplicate origin fetches: {}",
        record.summary.unique_urls, record.summary.duplicate_origin_fetches
    );
    if let Some(mem) = &record.memory.final_snapshot {
        let _ = writeln!(
            out,
            "  Memory at end: {} JS heap | {} DOM nodes | {} JS listeners",
            format_bytes(mem.js_heap_used_bytes),
            mem.dom_nodes,
            mem.js_event_listeners
        );
    }
    if let Some(trace) = &record.summary.trace_path {
        let _ = writeln!(out, "  Perfetto trace written to {trace}");
    }
    if let Some(filmstrip) = &record.summary.filmstrip_dir {
        let _ = writeln!(out, "  Filmstrip screenshots written to {filmstrip}");
    }

    if let Some(budgets) = checked_budgets {
        let _ = writeln!(out);
        let _ = writeln!(out, "BUDGETS");
        let rows = evaluate_budget_rows(record, budgets);
        if rows.is_empty() {
            let _ = writeln!(out, "  No budget thresholds configured");
        } else {
            let mut passed = 0usize;
            let mut failed = 0usize;
            for row in &rows {
                let status = if row.violated {
                    failed += 1;
                    "FAIL"
                } else {
                    passed += 1;
                    "PASS"
                };
                let op = if row.violated { ">" } else { "<=" };
                let actual_str = format_metric_value(row.actual, row.unit);
                let limit_str = format_metric_value(Some(row.limit), row.unit);
                let _ = writeln!(
                    out,
                    "  {status:<5} {:<26} {:>12} {op} {:<12}",
                    row.metric, actual_str, limit_str
                );
            }
            let _ = writeln!(out, "  Result: {passed} passed, {failed} failed");
        }
    } else if !record.budget_violations.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "BUDGETS");
        for v in &record.budget_violations {
            let actual_str = format_metric_value(Some(v.actual), &v.unit);
            let limit_str = format_metric_value(Some(v.limit), &v.unit);
            let _ = writeln!(
                out,
                "  FAIL  {:<26} {:>12} > {:<12}",
                v.metric, actual_str, limit_str
            );
        }
    }

    out
}

pub fn format_diff_report(diff: &DiffReport) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "{:<26} {:>12} {:>12} {:>14}",
        "METRIC", "BEFORE", "AFTER", "DELTA"
    );
    for m in &diff.metrics {
        let b = format_metric_value(m.before, &m.unit);
        let a = format_metric_value(m.after, &m.unit);
        let d = format_metric_delta(m.delta, &m.unit);
        let note = m
            .note
            .as_deref()
            .map_or_else(String::new, |n| format!(" ({n})"));
        let _ = writeln!(out, "{:<26} {:>12} {:>12} {:>14}{}", m.name, b, a, d, note);
    }
    out
}

pub fn write_perfetto_trace(path: &Path, trace_events: &[Value]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let payload = json!({
        "traceEvents": trace_events,
    });
    let bytes = serde_json::to_vec(&payload)
        .map_err(|err| format!("failed to serialize Perfetto trace: {err}"))?;
    fs::write(path, bytes).map_err(|err| format!("failed to write trace {}: {err}", path.display()))
}

fn write_phase_row(out: &mut String, label: &str, phase: &PhaseSummary) {
    let js_used = phase
        .js_used_pct
        .map_or_else(|| "-".to_owned(), |p| format!("{p:.1}%"));
    let _ = writeln!(
        out,
        "  {:<30} {:>11} {:>10} {:>12} {:>11} {:>8} {:>9}",
        label,
        phase.origin_requests,
        phase.cache_or_sw_requests,
        format_bytes(phase.wire_bytes),
        format_bytes(phase.raw_bytes),
        format_bytes(phase.external_js_wire_bytes),
        js_used
    );
}

fn build_ttfb_extra(record: &FlightRecord) -> String {
    let mut parts = Vec::new();
    if let Some(status) = record.summary.document_status {
        parts.push(format!("HTTP {status}"));
    }
    if let Some(enc) = &record.summary.document_encoding {
        parts.push(enc.clone());
    }
    if record.summary.document_stream_chunks > 1 {
        parts.push(format!(
            "streamed in {} chunks",
            record.summary.document_stream_chunks
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("   ({})", parts.join(", "))
    }
}

fn format_kbps(kbps: u64) -> String {
    if kbps == 0 {
        "unthrottled".to_owned()
    } else {
        format!("{kbps} kbps")
    }
}

fn format_cpu(rate: f64) -> String {
    if (rate - rate.round()).abs() < 0.01 {
        format!("{rate:.0}")
    } else {
        format!("{rate:.1}")
    }
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn format_opt_ms(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), format_ms)
}

fn format_ms(v: f64) -> String {
    let val = normalize_zero(v);
    format!("{val:.1} ms")
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_metric_value(v: Option<f64>, unit: &str) -> String {
    let Some(val) = v.map(normalize_zero) else {
        return "-".to_owned();
    };
    match unit {
        "ms" => format!("{val:.1} ms"),
        "score" => format!("{val:.3}"),
        "bytes" => format_bytes(val.max(0.0) as u64),
        "count" => format!("{val:.0}"),
        _ => format!("{val:.2}"),
    }
}

fn format_metric_delta(v: Option<f64>, unit: &str) -> String {
    let Some(val) = v.map(normalize_zero) else {
        return "-".to_owned();
    };
    let sign = if val > 0.0 { "+" } else { "" };
    match unit {
        "ms" => format!("{sign}{val:.1} ms"),
        "score" => format!("{sign}{val:.3}"),
        "bytes" => {
            let abs = val.abs();
            let prefix = if val < 0.0 {
                "-"
            } else if val > 0.0 {
                "+"
            } else {
                ""
            };
            format!("{prefix}{}", format_bytes(abs as u64))
        }
        "count" => format!("{sign}{val:.0}"),
        _ => format!("{sign}{val:.2}"),
    }
}

fn format_long_task_location(w: &LongTaskEntry) -> String {
    let file_loc = w.script_url.as_deref().map(|u| {
        let mut s = short_name(u).to_owned();
        if let Some(line) = w.line {
            let _ = write!(s, ":{line}");
            if let Some(col) = w.column {
                let _ = write!(s, ":{col}");
            }
        }
        s
    });
    match (w.function_name.as_deref(), file_loc) {
        (Some(fn_name), Some(fl)) => format!(" in {fn_name} ({fl})"),
        (Some(fn_name), None) => format!(" in {fn_name}"),
        (None, Some(fl)) => format!(" in {fl}"),
        (None, None) => String::new(),
    }
}

fn short_name(url: &str) -> &str {
    let without_query = url.split('?').next().unwrap_or(url);
    without_query.rsplit('/').next().unwrap_or(without_query)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
