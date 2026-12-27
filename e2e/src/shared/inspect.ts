import { resolveChromeBin, resolveKelvacBin, runCmd } from './env.ts';

export interface PhaseSummary {
	origin_requests: number;
	cache_or_sw_requests: number;
	wire_bytes: number;
	raw_bytes: number;
	external_js_files: number;
	external_js_wire_bytes: number;
	js_used_pct?: number;
	external_js_urls: string[];
}

export interface StepPhase {
	index: number;
	step: string;
	start_ms: number;
	end_ms: number;
	paint_ms?: number;
	summary: PhaseSummary;
	soft_nav?: unknown;
}

export interface TimelineEntry {
	ts_ms: number;
	kind: string;
	label: string;
	detail?: string;
	initiator?: unknown;
	kelva?: unknown;
}

export interface ResourceRecord {
	url: string;
	path: string;
	method: string;
	resource_type: string;
	status?: number;
	content_encoding?: string;
	cache_control?: string;
	content_type?: string;
	origin_hits: number;
	cache_hits: number;
	wire_bytes: number;
	raw_bytes: number;
	cache_sources: string[];
	priority?: string;
	first_ts_ms?: number;
	js_used_bytes?: number;
	js_total_bytes?: number;
	css_used_bytes?: number;
	css_total_bytes?: number;
	initiator?: unknown;
	kelva?: unknown;
	chunks: Array<{ ts_ms: number; wire_bytes?: number; raw_bytes?: number }>;
}

export interface MemorySnapshot {
	ts_ms?: number;
	label?: string;
	js_heap_used_bytes: number;
	js_heap_total_bytes: number;
	dom_nodes: number;
	js_event_listeners: number;
}

export interface BudgetViolation {
	metric: string;
	unit: string;
	limit: number;
	actual: number;
}

export interface FlightRecord {
	schema_version: number;
	url: string;
	profile: { name: string; rtt_ms: number; down_kbps: number; up_kbps: number; cpu_rate: number; viewport_width: number; viewport_height: number };
	manifests: { kelva_manifest?: string; asset_manifest?: string; build_hash?: number };
	vitals: {
		ttfb_ms?: number;
		fp_ms?: number;
		fcp_ms?: number;
		lcp_ms?: number;
		lcp_selector?: string;
		lcp_candidates: unknown[];
		cls: number;
		layout_shifts: unknown[];
		tbt_ms: number;
		long_tasks: unknown[];
		inp_ms?: number;
		dom_content_loaded_ms?: number;
		load_ms?: number;
	};
	phases: { pre_fcp: PhaseSummary; fcp_to_load: PhaseSummary; post_load_idle: PhaseSummary; steps: StepPhase[]; total: PhaseSummary };
	timeline: TimelineEntry[];
	resources: ResourceRecord[];
	console: { errors: unknown[]; warnings: unknown[]; csp_violations: unknown[] };
	memory: { initial?: MemorySnapshot; final_snapshot?: MemorySnapshot; snapshots: MemorySnapshot[] };
	summary: {
		unique_urls: number;
		duplicate_origin_fetches: number;
		inline_loader_detected: boolean;
		document_stream_chunks: number;
		document_status?: number;
		document_encoding?: string;
		trace_path?: string;
		filmstrip_dir?: string;
	};
	budget_violations?: BudgetViolation[];
}

export interface DiffMetric {
	name: string;
	unit: string;
	before?: number;
	after?: number;
	delta?: number;
	note?: string;
}

export interface DiffReport {
	before_url: string;
	after_url: string;
	metrics: DiffMetric[];
	added_pre_fcp_js: string[];
	removed_pre_fcp_js: string[];
}

export interface InspectOptions {
	configPath?: string;
	cwd?: string;
	network?: 'fast' | 'fast-4g' | 'slow-3g' | 'high-rtt';
	rttMs?: number;
	downKbps?: number;
	upKbps?: number;
	cpu?: number;
	viewport?: string;
	steps?: string[];
	check?: boolean;
	budgets?: string[];
	tracePath?: string;
	timeoutMs?: number;
}

export interface RawInspectResult {
	code: number | null;
	stdout: string;
	stderr: string;
	record: FlightRecord;
}

export async function runInspectRaw(url: string, opts: InspectOptions = {}): Promise<RawInspectResult> {
	const kelvac = resolveKelvacBin();
	const args: string[] = ['--json'];
	if (opts.configPath) {
		args.push('-c', opts.configPath);
	}
	args.push('inspect', url);

	if (opts.network) {
		args.push('--network', opts.network);
	}
	if (opts.rttMs !== undefined) {
		args.push('--rtt-ms', String(opts.rttMs));
	}
	if (opts.downKbps !== undefined) {
		args.push('--down-kbps', String(opts.downKbps));
	}
	if (opts.upKbps !== undefined) {
		args.push('--up-kbps', String(opts.upKbps));
	}
	if (opts.cpu !== undefined) {
		args.push('--cpu', String(opts.cpu));
	}
	if (opts.viewport) {
		args.push('--viewport', opts.viewport);
	}
	const chrome = resolveChromeBin();
	if (chrome) {
		args.push('--chrome', chrome);
	}
	for (const step of opts.steps ?? []) {
		args.push('--do', step);
	}
	if (opts.check) {
		args.push('--check');
	}
	for (const budget of opts.budgets ?? []) {
		args.push('--budget', budget);
	}
	if (opts.tracePath) {
		args.push('--trace', opts.tracePath);
	}

	const result = await runCmd(kelvac, args, { cwd: opts.cwd, timeoutMs: opts.timeoutMs ?? 90_000 });
	let record: FlightRecord;
	try {
		record = JSON.parse(result.stdout) as FlightRecord;
	} catch {
		throw new Error(`kelvac inspect produced non-JSON stdout (exit ${String(result.code)}):\nSTDOUT:\n${result.stdout}\nSTDERR:\n${result.stderr}`);
	}
	return { code: result.code, stdout: result.stdout, stderr: result.stderr, record };
}

export async function runInspect(url: string, opts: InspectOptions = {}): Promise<FlightRecord> {
	const result = await runInspectRaw(url, opts);
	if (result.code !== 0) {
		throw new Error(`kelvac inspect failed (exit ${String(result.code)}):\nSTDOUT:\n${result.stdout}\nSTDERR:\n${result.stderr}`);
	}
	return result.record;
}

export async function runInspectDiff(beforePath: string, afterPath: string): Promise<DiffReport> {
	const kelvac = resolveKelvacBin();
	const result = await runCmd(kelvac, ['--json', 'inspect', 'diff', beforePath, afterPath], { timeoutMs: 15_000 });
	if (result.code !== 0) {
		throw new Error(`kelvac inspect diff failed (exit ${String(result.code)}):\nSTDOUT:\n${result.stdout}\nSTDERR:\n${result.stderr}`);
	}
	return JSON.parse(result.stdout) as DiffReport;
}
