use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::config::InspectBudgetsConfig;

pub const FLIGHT_RECORD_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlightRecord {
    pub schema_version: u32,
    pub url: String,
    pub profile: NetworkProfileRecord,
    pub manifests: ManifestInfo,
    pub vitals: VitalsRecord,
    pub phases: PhasesRecord,
    pub timeline: Vec<TimelineEvent>,
    pub resources: Vec<ResourceRecord>,
    pub console: ConsoleRecord,
    pub memory: MemoryRecord,
    pub summary: SummaryRecord,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budget_violations: Vec<BudgetViolation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetViolation {
    pub metric: String,
    pub unit: String,
    pub limit: f64,
    pub actual: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetCheckRow {
    pub metric: &'static str,
    pub unit: &'static str,
    pub limit: f64,
    pub actual: Option<f64>,
    pub violated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkProfileRecord {
    pub name: String,
    pub rtt_ms: u64,
    pub down_kbps: u64,
    pub up_kbps: u64,
    pub cpu_rate: f64,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kelva_manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_hash: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VitalsRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fp_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fcp_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lcp_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lcp_selector: Option<String>,
    #[serde(default)]
    pub lcp_candidates: Vec<LcpCandidate>,
    pub cls: f64,
    #[serde(default)]
    pub layout_shifts: Vec<LayoutShiftEntry>,
    pub tbt_ms: f64,
    #[serde(default)]
    pub long_tasks: Vec<LongTaskEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inp_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dom_content_loaded_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LcpCandidate {
    pub ts_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutShiftEntry {
    pub ts_ms: f64,
    pub value: f64,
    pub had_recent_input: bool,
    #[serde(default)]
    pub selectors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shift_px: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_slot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LongTaskEntry {
    pub ts_ms: f64,
    pub duration_ms: f64,
    pub blocking_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhasesRecord {
    pub pre_fcp: PhaseSummary,
    pub fcp_to_load: PhaseSummary,
    pub post_load_idle: PhaseSummary,
    #[serde(default)]
    pub steps: Vec<StepPhaseSummary>,
    pub total: PhaseSummary,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhaseSummary {
    pub origin_requests: u32,
    pub cache_or_sw_requests: u32,
    pub wire_bytes: u64,
    pub raw_bytes: u64,
    pub external_js_files: u32,
    pub external_js_wire_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js_used_pct: Option<f64>,
    #[serde(default)]
    pub external_js_urls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepPhaseSummary {
    pub index: usize,
    pub step: String,
    pub start_ms: f64,
    pub end_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paint_ms: Option<f64>,
    pub summary: PhaseSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soft_nav: Option<SoftNavSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoftNavSummary {
    pub from: String,
    pub to: String,
    pub origin_requests: u32,
    pub prefetch_hits: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_to_paint_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitiatorInfo {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KelvaAttribution {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount_attr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamChunkRecord {
    pub index: usize,
    pub ts_ms: f64,
    pub wire_bytes: u64,
    pub raw_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swapped_slot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceRecord {
    pub url: String,
    pub path: String,
    pub method: String,
    pub resource_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub origin_hits: u32,
    pub cache_hits: u32,
    pub wire_bytes: u64,
    pub raw_bytes: u64,
    #[serde(default)]
    pub cache_sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_ts_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiator: Option<InitiatorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kelva: Option<KelvaAttribution>,
    #[serde(default)]
    pub chunks: Vec<StreamChunkRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub ts_ms: f64,
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiator: Option<InitiatorInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kelva: Option<KelvaAttribution>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConsoleRecord {
    #[serde(default)]
    pub errors: Vec<ConsoleEntry>,
    #[serde(default)]
    pub warnings: Vec<ConsoleEntry>,
    #[serde(default)]
    pub csp_violations: Vec<CspViolation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub ts_ms: f64,
    pub level: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CspViolation {
    pub ts_ms: f64,
    pub violated_directive: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial: Option<MemorySnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_snapshot: Option<MemorySnapshot>,
    #[serde(default)]
    pub snapshots: Vec<MemorySnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub ts_ms: f64,
    pub label: String,
    pub js_heap_used_bytes: u64,
    pub js_heap_total_bytes: u64,
    pub dom_nodes: u64,
    pub js_event_listeners: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SummaryRecord {
    pub unique_urls: usize,
    pub duplicate_origin_fetches: u32,
    pub inline_loader_detected: bool,
    pub document_stream_chunks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filmstrip_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub before_url: String,
    pub after_url: String,
    pub metrics: Vec<MetricDiff>,
    pub added_pre_fcp_js: Vec<String>,
    pub removed_pre_fcp_js: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricDiff {
    pub name: String,
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RequestSample {
    pub ts_ms: f64,
    pub url: String,
    pub is_origin: bool,
    pub is_js: bool,
    pub wire_bytes: u64,
    pub raw_bytes: u64,
    pub js_used_bytes: Option<u64>,
    pub js_total_bytes: Option<u64>,
}

pub fn aggregate_phase(samples: &[&RequestSample]) -> PhaseSummary {
    let mut origin_requests = 0u32;
    let mut cache_or_sw_requests = 0u32;
    let mut wire_bytes = 0u64;
    let mut raw_bytes = 0u64;
    let mut external_js_files = 0u32;
    let mut external_js_wire_bytes = 0u64;
    let mut js_used_total = 0u64;
    let mut js_bytes_total = 0u64;
    let mut external_js_urls = Vec::new();

    for sample in samples {
        if sample.is_origin {
            origin_requests += 1;
        } else {
            cache_or_sw_requests += 1;
        }
        wire_bytes = wire_bytes.saturating_add(sample.wire_bytes);
        raw_bytes = raw_bytes.saturating_add(sample.raw_bytes);
        if sample.is_js {
            external_js_files += 1;
            external_js_wire_bytes = external_js_wire_bytes.saturating_add(sample.wire_bytes);
            if !external_js_urls.contains(&sample.url) {
                external_js_urls.push(sample.url.clone());
            }
            if let (Some(used), Some(total)) = (sample.js_used_bytes, sample.js_total_bytes) {
                js_used_total = js_used_total.saturating_add(used);
                js_bytes_total = js_bytes_total.saturating_add(total);
            }
        }
    }

    let js_used_pct = if js_bytes_total > 0 {
        Some((js_used_total as f64 / js_bytes_total as f64) * 100.0)
    } else {
        None
    };

    PhaseSummary {
        origin_requests,
        cache_or_sw_requests,
        wire_bytes,
        raw_bytes,
        external_js_files,
        external_js_wire_bytes,
        js_used_pct,
        external_js_urls,
    }
}

pub fn compute_diff(before: &FlightRecord, after: &FlightRecord) -> DiffReport {
    let mut metrics = Vec::new();

    let push_opt = |list: &mut Vec<MetricDiff>,
                    name: &str,
                    unit: &str,
                    b: Option<f64>,
                    a: Option<f64>,
                    note: Option<String>| {
        let delta = match (b, a) {
            (Some(bv), Some(av)) => Some(av - bv),
            _ => None,
        };
        list.push(MetricDiff {
            name: name.to_owned(),
            unit: unit.to_owned(),
            before: b,
            after: a,
            delta,
            note,
        });
    };

    push_opt(
        &mut metrics,
        "TTFB",
        "ms",
        before.vitals.ttfb_ms,
        after.vitals.ttfb_ms,
        None,
    );
    push_opt(
        &mut metrics,
        "FCP",
        "ms",
        before.vitals.fcp_ms,
        after.vitals.fcp_ms,
        None,
    );
    push_opt(
        &mut metrics,
        "LCP",
        "ms",
        before.vitals.lcp_ms,
        after.vitals.lcp_ms,
        None,
    );
    push_opt(
        &mut metrics,
        "CLS",
        "score",
        Some(before.vitals.cls),
        Some(after.vitals.cls),
        None,
    );
    push_opt(
        &mut metrics,
        "TBT",
        "ms",
        Some(before.vitals.tbt_ms),
        Some(after.vitals.tbt_ms),
        None,
    );

    let before_js_set: BTreeSet<&str> = before
        .phases
        .pre_fcp
        .external_js_urls
        .iter()
        .map(|u| short_url_name(u))
        .collect();
    let after_js_set: BTreeSet<&str> = after
        .phases
        .pre_fcp
        .external_js_urls
        .iter()
        .map(|u| short_url_name(u))
        .collect();

    let removed_pre_fcp_js: Vec<String> = before_js_set
        .iter()
        .filter(|k| !after_js_set.contains(*k))
        .map(|k| (*k).to_owned())
        .collect();
    let added_pre_fcp_js: Vec<String> = after_js_set
        .iter()
        .filter(|k| !before_js_set.contains(*k))
        .map(|k| (*k).to_owned())
        .collect();

    let js_note = match (removed_pre_fcp_js.is_empty(), added_pre_fcp_js.is_empty()) {
        (false, true) => Some(format!(
            "-{} file{}: {}",
            removed_pre_fcp_js.len(),
            if removed_pre_fcp_js.len() == 1 {
                ""
            } else {
                "s"
            },
            removed_pre_fcp_js.join(", ")
        )),
        (true, false) => Some(format!(
            "+{} file{}: {}",
            added_pre_fcp_js.len(),
            if added_pre_fcp_js.len() == 1 { "" } else { "s" },
            added_pre_fcp_js.join(", ")
        )),
        (false, false) => Some(format!(
            "+{} / -{} files: +[{}] -[{}]",
            added_pre_fcp_js.len(),
            removed_pre_fcp_js.len(),
            added_pre_fcp_js.join(", "),
            removed_pre_fcp_js.join(", ")
        )),
        (true, true) => None,
    };

    push_opt(
        &mut metrics,
        "Pre-FCP external JS",
        "bytes",
        Some(before.phases.pre_fcp.external_js_wire_bytes as f64),
        Some(after.phases.pre_fcp.external_js_wire_bytes as f64),
        js_note,
    );
    push_opt(
        &mut metrics,
        "Total wire bytes",
        "bytes",
        Some(before.phases.total.wire_bytes as f64),
        Some(after.phases.total.wire_bytes as f64),
        None,
    );
    push_opt(
        &mut metrics,
        "Duplicate origin fetches",
        "count",
        Some(f64::from(before.summary.duplicate_origin_fetches)),
        Some(f64::from(after.summary.duplicate_origin_fetches)),
        None,
    );

    DiffReport {
        before_url: before.url.clone(),
        after_url: after.url.clone(),
        metrics,
        added_pre_fcp_js,
        removed_pre_fcp_js,
    }
}

fn short_url_name(url: &str) -> &str {
    let without_query = url.split('?').next().unwrap_or(url);
    without_query
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(without_query)
}

pub fn evaluate_budget_rows(
    record: &FlightRecord,
    budgets: &InspectBudgetsConfig,
) -> Vec<BudgetCheckRow> {
    let mut rows = Vec::new();
    let mut check =
        |metric: &'static str, unit: &'static str, limit_opt: Option<f64>, actual: Option<f64>| {
            if let Some(limit) = limit_opt {
                let violated = actual.is_some_and(|act| act > limit);
                rows.push(BudgetCheckRow {
                    metric,
                    unit,
                    limit,
                    actual,
                    violated,
                });
            }
        };

    check("ttfb_ms", "ms", budgets.ttfb_ms, record.vitals.ttfb_ms);
    check("fcp_ms", "ms", budgets.fcp_ms, record.vitals.fcp_ms);
    check("lcp_ms", "ms", budgets.lcp_ms, record.vitals.lcp_ms);
    check("cls", "score", budgets.cls, Some(record.vitals.cls));
    check("tbt_ms", "ms", budgets.tbt_ms, Some(record.vitals.tbt_ms));
    check("inp_ms", "ms", budgets.inp_ms, record.vitals.inp_ms);
    check(
        "pre_fcp_external_js",
        "count",
        budgets.pre_fcp_external_js.map(|v| v as f64),
        Some(f64::from(record.phases.pre_fcp.external_js_files)),
    );
    check(
        "duplicate_origin_fetches",
        "count",
        budgets.duplicate_origin_fetches.map(|v| v as f64),
        Some(f64::from(record.summary.duplicate_origin_fetches)),
    );
    check(
        "max_wire_bytes",
        "bytes",
        budgets.max_wire_bytes.map(|v| v as f64),
        Some(record.phases.total.wire_bytes as f64),
    );
    check(
        "console_errors",
        "count",
        budgets.console_errors.map(|v| v as f64),
        Some(record.console.errors.len() as f64),
    );
    check(
        "csp_violations",
        "count",
        budgets.csp_violations.map(|v| v as f64),
        Some(record.console.csp_violations.len() as f64),
    );

    rows
}

pub fn evaluate_budgets(
    record: &FlightRecord,
    budgets: &InspectBudgetsConfig,
) -> Vec<BudgetViolation> {
    evaluate_budget_rows(record, budgets)
        .into_iter()
        .filter(|row| row.violated)
        .filter_map(|row| {
            Some(BudgetViolation {
                metric: row.metric.to_owned(),
                unit: row.unit.to_owned(),
                limit: row.limit,
                actual: row.actual?,
            })
        })
        .collect()
}
