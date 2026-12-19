import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, it } from 'node:test';

import type { RunningTestbed } from '../shared/testbed.ts';

import { runInspect, runInspectDiff } from '../shared/inspect.ts';
import { buildTestbed, startTestbedServer, TESTBED_DIR } from '../shared/testbed.ts';

const TESTBED_CONFIG = join(TESTBED_DIR, 'kelva.toml');

function appConsoleErrors(errors: unknown[]): unknown[] {
	return errors.filter((entry) => {
		if (typeof entry === 'object' && entry !== null && 'url' in entry && typeof entry.url === 'string') {
			return !entry.url.endsWith('/favicon.ico');
		}
		return true;
	});
}

describe('Kelva library invariants via kelvac --json inspect', () => {
	let testbed: RunningTestbed | undefined;

	before(async () => {
		await buildTestbed();
		testbed = await startTestbedServer();
	});

	after(async () => {
		await testbed?.stop();
	});

	function getTestbed(): RunningTestbed {
		assert.ok(testbed, 'testbed server not initialized');
		return testbed;
	}

	it('enforces loader-only first paint (0 external JS before FCP) and on-demand chunk wake-up on /landing', async () => {
		const testbed = getTestbed();
		const record = await runInspect(`${testbed.url}/landing`, {
			configPath: TESTBED_CONFIG,
			cwd: TESTBED_DIR,
			network: 'fast',
			steps: ['wait load', 'click #counter-inc', 'wait 300ms', 'scroll-to #below-fold-island', 'wait selector #below-fold-island[data-status="mounted"]'],
		});

		assert.equal(record.schema_version, 1);
		assert.equal(record.summary.inline_loader_detected, true, 'expected inline loader on /landing');
		assert.equal(record.phases.pre_fcp.external_js_files, 0, `expected 0 external JS files before FCP, saw: ${record.phases.pre_fcp.external_js_urls.join(', ')}`);
		assert.equal(record.summary.duplicate_origin_fetches, 0, 'expected 0 duplicate origin fetches');
		assert.equal(appConsoleErrors(record.console.errors).length, 0, `unexpected console errors: ${JSON.stringify(appConsoleErrors(record.console.errors))}`);
		assert.equal(record.console.csp_violations.length, 0, `unexpected CSP violations: ${JSON.stringify(record.console.csp_violations)}`);

		for (const res of record.resources) {
			assert.ok(res.origin_hits <= 1, `expected origin_hits <= 1 for ${res.url}, got ${res.origin_hits}`);
		}

		// Verify /_kv/* static assets report immutable Cache-Control
		const kvAssets = record.resources.filter((r) => r.path.startsWith('/_kv/') && (r.resource_type === 'Script' || r.resource_type === 'Stylesheet'));
		assert.ok(kvAssets.length > 0, 'expected on-demand /_kv/* chunks to load after click/scroll');
		for (const asset of kvAssets) {
			assert.match(asset.cache_control ?? '', /immutable/i, `expected immutable Cache-Control on ${asset.path}, got: ${String(asset.cache_control)}`);
		}
	});

	it('enforces progressive streaming (FCP fires before gated slot-b flush) on /stream', async () => {
		const testbed = getTestbed();
		await testbed.resetGates();
		try {
			const record = await runInspect(`${testbed.url}/stream?gate=slot-b`, {
				configPath: TESTBED_CONFIG,
				cwd: TESTBED_DIR,
				network: 'fast',
				steps: ['wait fcp', 'click #shell-inc', `http POST ${testbed.url}/__ctl/release/slot-b`, 'wait selector #slot-b-content', 'wait load'],
			});

			assert.ok(typeof record.vitals.fcp_ms === 'number' && record.vitals.fcp_ms > 0, 'expected FCP timestamp');
			assert.ok(record.summary.document_stream_chunks >= 2, `expected >= 2 streamed document chunks, got ${record.summary.document_stream_chunks}`);
			assert.equal(record.summary.duplicate_origin_fetches, 0);
			assert.equal(appConsoleErrors(record.console.errors).length, 0, `unexpected console errors: ${JSON.stringify(appConsoleErrors(record.console.errors))}`);

			// Verify document had a chunk flushed after FCP (when slot-b was released)
			const docResource = record.resources.find((r) => r.path.startsWith('/stream'));
			assert.ok(docResource, 'expected /stream document resource in inspect report');
			assert.ok(docResource.chunks.length >= 2, `expected >= 2 recorded chunks on /stream document, got ${docResource.chunks.length}`);
			const lastChunk = docResource.chunks[docResource.chunks.length - 1];
			assert.ok(
				lastChunk && lastChunk.ts_ms >= record.vitals.fcp_ms,
				`expected final streamed chunk (${String(lastChunk?.ts_ms)}ms) to flush after FCP (${record.vitals.fcp_ms}ms)`,
			);
		} finally {
			await testbed.resetGates();
		}
	});

	it('enforces zero duplicate origin fetches across hover prefetch and soft navigation on /prefetch-lab', async () => {
		const testbed = getTestbed();
		const record = await runInspect(`${testbed.url}/prefetch-lab`, {
			configPath: TESTBED_CONFIG,
			cwd: TESTBED_DIR,
			network: 'fast',
			steps: [
				'wait load',
				'hover #prefetch-none-stream',
				'wait 250ms',
				'hover #prefetch-hover-landing',
				'wait 500ms',
				'click #prefetch-hover-landing',
				'wait selector #landing-page',
				'wait 200ms',
			],
		});

		const hoverIndex = record.phases.steps.findIndex((step) => step.step === 'hover #prefetch-hover-landing');
		const clickIndex = record.phases.steps.findIndex((step) => step.step === 'click #prefetch-hover-landing');
		assert.ok(hoverIndex >= 0 && clickIndex > hoverIndex, 'expected hover and click steps in inspect report');

		const hoverSteps = record.phases.steps.slice(hoverIndex, clickIndex);
		const hoverRequests = hoverSteps.reduce((sum, step) => sum + step.summary.origin_requests + step.summary.cache_or_sw_requests, 0);
		assert.ok(hoverRequests > 0, 'expected hover on #prefetch-hover-landing to trigger prefetch requests');
		assert.equal(
			record.resources.some((res) => res.path.startsWith('/stream')),
			false,
			'expected hover on prefetch="none" link not to prefetch /stream',
		);
		assert.equal(record.summary.duplicate_origin_fetches, 0, 'expected 0 duplicate origin fetches across prefetch + soft nav');
		for (const res of record.resources) {
			assert.ok(res.origin_hits <= 1, `duplicate origin fetch for ${res.url} (origin_hits=${res.origin_hits})`);
		}
		assert.equal(appConsoleErrors(record.console.errors).length, 0, `unexpected console errors: ${JSON.stringify(appConsoleErrors(record.console.errors))}`);
	});

	it('enforces bounded DOM nodes and JS listeners after 25 soft-nav cycles and gc', async () => {
		const testbed = getTestbed();
		const steps: string[] = ['wait load', 'hover #ws-link-b', 'wait 200ms', 'gc'];
		for (let i = 0; i < 25; i++) {
			steps.push('click #ws-link-b', 'wait selector #workspace-b-page', 'click #ws-link-a', 'wait selector #workspace-a-page');
		}
		steps.push('gc');

		const record = await runInspect(`${testbed.url}/workspace/a`, { configPath: TESTBED_CONFIG, cwd: TESTBED_DIR, network: 'fast', steps, timeoutMs: 120_000 });

		const documentLoads = record.resources.filter((res) => res.resource_type === 'Document');
		assert.equal(documentLoads.length, 1, `expected soft navigations only (1 Document load), saw: ${documentLoads.map((res) => res.path).join(', ')}`);

		assert.equal(
			appConsoleErrors(record.console.errors).length,
			0,
			`unexpected console errors during 25 soft-nav cycles: ${JSON.stringify(appConsoleErrors(record.console.errors))}`,
		);

		const snapshots = record.memory.snapshots;
		const baseline = snapshots[0] ?? record.memory.initial;
		const finalSnap = snapshots[snapshots.length - 1] ?? record.memory.final_snapshot;
		assert.ok(baseline && finalSnap, 'expected baseline and final memory snapshots after gc');

		const domGrowth = finalSnap.dom_nodes - baseline.dom_nodes;
		const listenerGrowth = finalSnap.js_event_listeners - baseline.js_event_listeners;
		assert.ok(domGrowth <= 40, `DOM nodes grew excessively across 25 soft-nav cycles: baseline=${baseline.dom_nodes}, final=${finalSnap.dom_nodes} (+${domGrowth})`);
		assert.ok(
			listenerGrowth <= 30,
			`JS event listeners grew excessively across 25 soft-nav cycles: baseline=${baseline.js_event_listeners}, final=${finalSnap.js_event_listeners} (+${listenerGrowth})`,
		);

		// Verify static JS/CSS assets were not re-downloaded across 25 cycles
		const staticAssets = record.resources.filter((r) => r.path.startsWith('/_kv/'));
		for (const asset of staticAssets) {
			assert.ok(asset.origin_hits <= 1, `static asset ${asset.path} re-downloaded during soft-nav cycles (origin_hits=${asset.origin_hits})`);
		}
	});

	it('compares fast vs slow-3g network profiles with kelvac --json inspect diff', async () => {
		const testbed = getTestbed();
		const fastRecord = await runInspect(`${testbed.url}/landing`, { configPath: TESTBED_CONFIG, cwd: TESTBED_DIR, network: 'fast', steps: ['wait load'] });

		const slowRecord = await runInspect(`${testbed.url}/landing`, { configPath: TESTBED_CONFIG, cwd: TESTBED_DIR, network: 'slow-3g', steps: ['wait load'] });

		const tmp = await mkdtemp(join(tmpdir(), 'kelva-inspect-diff-'));
		try {
			const beforePath = join(tmp, 'fast.json');
			const afterPath = join(tmp, 'slow3g.json');
			await writeFile(beforePath, JSON.stringify(fastRecord, null, 2), 'utf8');
			await writeFile(afterPath, JSON.stringify(slowRecord, null, 2), 'utf8');

			const diff = await runInspectDiff(beforePath, afterPath);
			assert.equal(diff.before_url, fastRecord.url);
			assert.equal(diff.after_url, slowRecord.url);
			assert.ok(diff.metrics.length >= 5, `expected diff metrics, got ${diff.metrics.length}`);

			const ttfbMetric = diff.metrics.find((m) => m.name.toLowerCase().includes('ttfb'));
			assert.ok(ttfbMetric, 'expected TTFB metric in diff report');
			assert.equal(typeof ttfbMetric.before, 'number', `expected numeric fast TTFB, got ${String(ttfbMetric.before)}`);
			assert.equal(typeof ttfbMetric.after, 'number', `expected numeric slow-3g TTFB, got ${String(ttfbMetric.after)}`);
			assert.ok((ttfbMetric.after as number) > (ttfbMetric.before as number), `expected slow-3g TTFB (${String(ttfbMetric.after)}ms) > fast TTFB (${String(ttfbMetric.before)}ms)`);
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});
});
