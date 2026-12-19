import type { Component, Signal } from '@kelva/core';

import { computed, lazy$, onMountClient, signal } from '@kelva/core';

import { SectionHeading } from '~/components/SectionHeading';
import { Sheet } from '~/components/Sheet';

import '~/diagrams.css';

interface LiveMetrics {
	readonly ttfbLabel: string;
	readonly loadTimeLabel: string;
	readonly chunkPath: string;
	readonly sizeLabel: string;
	readonly prefetchTimeLabel: string;
	readonly fetchNetLabel: string;
	readonly wasPrefetched: boolean;
}

interface LifecycleSignals {
	readonly phase: Signal<number>;
	readonly playX: Signal<number>;
	readonly ctrState: Signal<string>;
	readonly bagState: Signal<string>;
	readonly count: Signal<number>;
	readonly bagCount: Signal<number>;
	readonly kbpHex: Signal<string>;
	readonly elapsed: Signal<string>;
	readonly chunkLabel: Signal<string>;
	readonly chunkSize: Signal<string>;
	readonly narLead: Signal<string>;
	readonly narText: Signal<string>;
}

const timersByRoot = new WeakMap<Element, Set<ReturnType<typeof setTimeout>>>();

function getRootFromEvent(event: Event): Element | null {
	return (event.currentTarget as Element | null)?.closest('#lifecycle') ?? document.getElementById('lifecycle');
}

function getTimerSet(root: Element): Set<ReturnType<typeof setTimeout>> {
	let timers = timersByRoot.get(root);
	if (!timers) {
		timers = new Set();
		timersByRoot.set(root, timers);
	}
	return timers;
}

function scheduleTimer(root: Element | null, fn: () => void, ms: number): ReturnType<typeof setTimeout> {
	const timers = root ? getTimerSet(root) : null;
	const id = setTimeout(() => {
		timers?.delete(id);
		fn();
	}, ms);
	timers?.add(id);
	return id;
}

function clearTimers(root: Element | null): void {
	if (!root) {
		return;
	}
	const timers = timersByRoot.get(root);
	if (!timers) {
		return;
	}
	for (const id of timers) {
		clearTimeout(id);
	}
	timers.clear();
}

function leHex(n: number): string {
	return [n & 255, (n >> 8) & 255, (n >> 16) & 255, (n >> 24) & 255].map((b) => b.toString(16).toUpperCase().padStart(2, '0')).join(' ');
}

function formatBytes(bytes: number): string {
	if (bytes <= 0) {
		return 'cached';
	}
	if (bytes < 1024) {
		return `${bytes} B`;
	}
	return `${(bytes / 1024).toFixed(1)} KB`;
}

function formatSec(ms: number): string {
	return `${(Math.max(0, ms) / 1000).toFixed(2)} s`;
}

function readLiveMetrics(): LiveMetrics {
	const nav = performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined;
	const ttfbMs = nav ? Math.round(nav.responseStart) : 0;
	const loadMs = nav && nav.domContentLoadedEventEnd > 0 ? nav.domContentLoadedEventEnd : nav ? nav.responseEnd : 0;
	const resources = performance.getEntriesByType('resource') as PerformanceResourceTiming[];
	const entry = resources.find((r) => r.name.includes('/_kv/cmp_lifecycl_'));
	let chunkPath = '/_kv/cmp_lifecycl_*.js';
	let sizeLabel = 'chunk';
	let prefetchTimeLabel = formatSec(performance.now());
	let fetchNetLabel = 'off-thread';
	let wasPrefetched = false;

	if (entry) {
		try {
			chunkPath = new URL(entry.name).pathname;
		} catch {
			chunkPath = entry.name;
		}
		const bytes = entry.encodedBodySize || entry.transferSize || entry.decodedBodySize;
		sizeLabel = formatBytes(bytes);
		prefetchTimeLabel = formatSec(entry.startTime);
		if (entry.transferSize === 0 && entry.encodedBodySize > 0) {
			fetchNetLabel = 'cache hit';
		} else if (entry.duration > 0) {
			fetchNetLabel = `${Math.max(1, Math.round(entry.duration))} ms`;
		}
		wasPrefetched = entry.responseEnd > 0 && performance.now() - entry.responseEnd > 50;
	}

	return { ttfbLabel: ttfbMs > 0 ? `${ttfbMs} ms TTFB` : 'local TTFB', loadTimeLabel: formatSec(loadMs), chunkPath, sizeLabel, prefetchTimeLabel, fetchNetLabel, wasPrefetched };
}

function appendLog(time: string, phaseLabel: string, prefix: string, codeText: string, suffix: string, net: string, zero: boolean): void {
	const tbody = document.querySelector<HTMLTableSectionElement>('[data-lifecycle-log]');
	if (!tbody) {
		return;
	}
	const tr = document.createElement('tr');
	tr.className = 'row-in';

	const timeTd = document.createElement('td');
	timeTd.className = 'border-b border-rule px-2.5 py-1.5 font-mono text-xs';
	timeTd.textContent = time;

	const phaseTd = document.createElement('td');
	phaseTd.className = 'border-b border-rule px-2.5 py-1.5 font-semibold text-ink';
	phaseTd.textContent = phaseLabel;

	const msgTd = document.createElement('td');
	msgTd.className = 'border-b border-rule px-2.5 py-1.5';
	if (prefix) {
		msgTd.append(prefix);
	}
	if (codeText) {
		const codeEl = document.createElement('code');
		codeEl.textContent = codeText;
		msgTd.append(codeEl);
	}
	if (suffix) {
		msgTd.append(suffix);
	}

	const netTd = document.createElement('td');
	netTd.className = zero
		? 'px-2.5 py-1.5 border-b border-rule font-mono text-xs font-semibold whitespace-nowrap text-ok'
		: 'px-2.5 py-1.5 border-b border-rule font-mono text-xs whitespace-nowrap';
	netTd.textContent = net;

	tr.append(timeTd, phaseTd, msgTd, netTd);
	tbody.append(tr);

	const wrap = tbody.closest<HTMLElement>('[data-lifecycle-log-wrap]');
	if (wrap) {
		wrap.scrollTop = wrap.scrollHeight;
	}
}

function resetLog(metrics: LiveMetrics): void {
	const tbody = document.querySelector<HTMLTableSectionElement>('[data-lifecycle-log]');
	if (!tbody) {
		return;
	}
	tbody.replaceChildren();
	appendLog(metrics.loadTimeLabel, 'Load', 'HTML + KBP state painted (0 B component JS executed)', '', '', metrics.ttfbLabel, false);
}

function resetState(root: Element | null, s: LifecycleSignals, metrics: LiveMetrics, narText: string): void {
	clearTimers(root);
	s.chunkLabel.value = metrics.chunkPath;
	s.chunkSize.value = metrics.sizeLabel;
	s.ctrState.value = 'idle';
	s.bagState.value = 'idle';
	s.count.value = 0;
	s.kbpHex.value = '00 00 00 00';
	s.bagCount.value = 0;
	s.phase.value = 0;
	s.playX.value = 205;
	s.elapsed.value = metrics.loadTimeLabel;
	s.narLead.value = 'Step 1 · Page load:';
	s.narText.value = narText;
	resetLog(metrics);
}

function prefetchCard(root: Element | null, s: LifecycleSignals, target: Signal<string>): void {
	if (target.value !== 'idle') {
		return;
	}
	const metrics = readLiveMetrics();
	s.chunkLabel.value = metrics.chunkPath;
	s.chunkSize.value = metrics.sizeLabel;
	target.value = 'fetching';
	s.phase.value = Math.max(s.phase.value, 1);
	s.playX.value = Math.max(s.playX.value, 405);
	s.elapsed.value = metrics.prefetchTimeLabel;
	s.narLead.value = 'Prefetching:';
	s.narText.value = `Loading ${metrics.chunkPath} (${metrics.sizeLabel}) off the main thread...`;
	scheduleTimer(
		root,
		() => {
			if (target.value === 'fetching') {
				target.value = 'cached';
				s.playX.value = Math.max(s.playX.value, 490);
				s.narLead.value = metrics.wasPrefetched ? 'Already prefetched:' : 'Cached:';
				s.narText.value = metrics.wasPrefetched
					? `${metrics.chunkPath} (${metrics.sizeLabel}) was prefetched at ${metrics.prefetchTimeLabel}. Click to execute.`
					: `${metrics.chunkPath} (${metrics.sizeLabel}) is cached and ready. Click to execute.`;
				appendLog(metrics.prefetchTimeLabel, 'Prefetch', 'Cached ', metrics.chunkPath, ` (${metrics.sizeLabel}, not executed yet)`, metrics.fetchNetLabel, false);
			}
		},
		260,
	);
}

function focusCard(s: LifecycleSignals, target: Signal<string>): void {
	if (target.value !== 'idle') {
		return;
	}
	const metrics = readLiveMetrics();
	s.chunkLabel.value = metrics.chunkPath;
	s.chunkSize.value = metrics.sizeLabel;
	target.value = 'cached';
	s.phase.value = Math.max(s.phase.value, 1);
	s.playX.value = Math.max(s.playX.value, 490);
	s.elapsed.value = metrics.prefetchTimeLabel;
	s.narLead.value = 'Cached:';
	s.narText.value = `${metrics.chunkPath} (${metrics.sizeLabel}) is cached and ready. Still 0 ms run on the main thread.`;
	appendLog(metrics.prefetchTimeLabel, 'Prefetch', 'Cached ', metrics.chunkPath, ` (${metrics.sizeLabel}, not executed yet)`, metrics.fetchNetLabel, false);
}

function executeCard(s: LifecycleSignals, target: Signal<string>, name: string, counter: Signal<number>, updateKbp: boolean): void {
	const t0 = performance.now();
	const metrics = readLiveMetrics();
	s.chunkLabel.value = metrics.chunkPath;
	s.chunkSize.value = metrics.sizeLabel;
	const wasCached = target.value === 'cached' || target.value === 'executed' || metrics.wasPrefetched;
	target.value = 'executed';
	s.phase.value = 2;
	s.playX.value = 588;
	s.elapsed.value = formatSec(t0);
	counter.value += 1;
	if (updateKbp) {
		s.kbpHex.value = leHex(counter.value);
	}
	const execMs = Math.max(0.1, performance.now() - t0).toFixed(1);
	s.narLead.value = 'Executed:';
	s.narText.value = updateKbp
		? `${name} ran from ${metrics.chunkPath} in ${execMs} ms with 0 ms network wait. KBP state updated in place.`
		: `${name} ran from ${metrics.chunkPath} in ${execMs} ms with 0 ms network wait.`;
	const field = updateKbp ? 'count' : 'items';
	appendLog(formatSec(t0), 'Execute', '', name, ` ran from cache -> ${field} = ${counter.value} (${execMs} ms)`, wasCached ? '0 ms' : metrics.fetchNetLabel, true);
}

const BADGE_CLASS =
	'ml-auto min-w-[108px] border border-dashed border-rule px-1.5 py-0.5 text-center font-mono text-[0.6875rem] font-medium whitespace-nowrap text-dim data-[s=fetching]:border-solid data-[s=fetching]:border-info data-[s=fetching]:bg-info-bg data-[s=fetching]:text-info data-[s=cached]:border-solid data-[s=cached]:border-ok data-[s=cached]:bg-ok-bg data-[s=cached]:text-ok data-[s=executed]:border-solid data-[s=executed]:border-accent data-[s=executed]:bg-accent data-[s=executed]:text-accent-ink';

const STEP_CLASS =
	'border-b border-ink p-3.5 transition md:border-r md:border-b-0 md:last:border-r-0 data-[active=true]:bg-accent-tint data-[active=true]:shadow-[inset_0_3px_0_var(--accent)]';

const ACTION_BTN_CLASS =
	'inline-flex cursor-pointer items-baseline gap-2 border-2 border-ink bg-paper px-3.5 py-2.5 text-sm font-semibold uppercase tracking-[0.05em] text-ink shadow-[3px_3px_0_var(--ink)] transition hover:bg-ink hover:text-paper active:translate-x-[3px] active:translate-y-[3px] active:shadow-none';

export const LifecycleSheet: Component = () => {
	const phase = signal(0);
	const playX = signal(205);
	const ctrState = signal('idle');
	const bagState = signal('idle');
	const count = signal(0);
	const doubled = computed(() => count.value * 2);
	const bagCount = signal(0);
	const kbpHex = signal('00 00 00 00');
	const elapsed = signal('0.00 s');
	const chunkLabel = signal('/_kv/cmp_lifecycl_*.js');
	const chunkSize = signal('chunk');
	const narLead = signal('Step 1 · Page load:');
	const narText = signal('HTML & KBP painted with 0 B component JS executed. Play walkthrough, or hover and click.');

	onMountClient(
		() => {
			const root = document.getElementById('lifecycle');
			const startPrefetchAnim = (): void => {
				if (phase.value >= 1) {
					return;
				}
				const metrics = readLiveMetrics();
				chunkLabel.value = metrics.chunkPath;
				chunkSize.value = metrics.sizeLabel;
				ctrState.value = 'fetching';
				bagState.value = 'fetching';
				phase.value = 1;
				playX.value = 405;
				elapsed.value = metrics.prefetchTimeLabel;
				narLead.value = 'Prefetching:';
				narText.value = `Background worker prefetched ${metrics.chunkPath} (${metrics.sizeLabel}) off the main thread...`;
				scheduleTimer(
					root,
					() => {
						if (ctrState.value === 'fetching') {
							ctrState.value = 'cached';
						}
						if (bagState.value === 'fetching') {
							bagState.value = 'cached';
						}
						if (phase.value === 1) {
							playX.value = 490;
							narLead.value = 'Cached:';
							narText.value = `${metrics.chunkPath} (${metrics.sizeLabel}) is cached and ready. Click a button to execute with 0 ms network wait.`;
							appendLog(metrics.prefetchTimeLabel, 'Prefetch', 'Worker cached ', metrics.chunkPath, ` (${metrics.sizeLabel}, not executed yet)`, metrics.fetchNetLabel, false);
						}
					},
					500,
				);
			};

			let scheduled = false;
			const scheduleStart = (): void => {
				if (scheduled) {
					return;
				}
				scheduled = true;
				scheduleTimer(root, startPrefetchAnim, 450);
			};

			const svg = document.querySelector('#lifecycle svg.td');
			if (!svg || typeof IntersectionObserver !== 'function') {
				scheduleStart();
				return () => {
					clearTimers(root);
				};
			}
			const obs = new IntersectionObserver(
				(entries) => {
					for (const entry of entries) {
						if (entry.isIntersecting) {
							obs.disconnect();
							scheduleStart();
							return;
						}
					}
				},
				{ threshold: 0.45 },
			);
			obs.observe(svg);
			return () => {
				obs.disconnect();
				clearTimers(root);
			};
		},
		{ trigger: 'visible' },
	);

	return (
		<Sheet
			id="lifecycle"
			ariaLabel="Load lifecycle"
			headerLeft="Kelva · Load Lifecycle"
			headerRight="Downloaded early, executed late"
			footerLeft="Kelva"
			footerRight="Page 2 · Load lifecycle"
			contentAuto>
			<SectionHeading number="01">Load lifecycle: zero hydration, zero click wait</SectionHeading>
			<p class="mb-4 text-base leading-relaxed text-body">
				Most frameworks download and execute all your component JavaScript as soon as the page opens. Kelva separates <strong class="font-semibold text-ink">downloading</strong>{' '}
				from <strong class="font-semibold text-ink">running</strong>: HTML paints immediately, handlers prefetch quietly off the main thread, and code executes only when you
				actually interact.
			</p>

			<div class="my-4 grid grid-cols-1 border border-ink md:grid-cols-3">
				<div class={STEP_CLASS} data-active={phase.value === 0 ? 'true' : 'false'}>
					<div class="mb-1 font-mono text-xs font-semibold uppercase tracking-[0.06em] text-accent">Step 1 · On page load</div>
					<strong class="mb-1 block text-base font-semibold text-ink">0 B of component JS runs</strong>
					<span class="block text-sm leading-snug text-dim">Server streams HTML and KBP state. The page is painted with zero hydration work.</span>
				</div>
				<div class={STEP_CLASS} data-active={phase.value === 1 ? 'true' : 'false'}>
					<div class="mb-1 font-mono text-xs font-semibold uppercase tracking-[0.06em] text-accent">Step 2 · In the background</div>
					<strong class="mb-1 block text-base font-semibold text-ink">Handlers download early</strong>
					<span class="block text-sm leading-snug text-dim">A Web Worker prefetches visible or hovered handlers and saves them in the Service Worker cache.</span>
				</div>
				<div class={`${STEP_CLASS} border-b-0`} data-active={phase.value === 2 ? 'true' : 'false'}>
					<div class="mb-1 font-mono text-xs font-semibold uppercase tracking-[0.06em] text-accent">Step 3 · When you click</div>
					<strong class="mb-1 block text-base font-semibold text-ink">Instant run, 0 ms network</strong>
					<span class="block text-sm leading-snug text-dim">The handler is already in cache. Only that handler executes, updating state in place.</span>
				</div>
			</div>

			<div
				aria-live="polite"
				class="mb-3.5 flex min-h-11 flex-col justify-between gap-2 border-[1.5px] border-ink border-l-[5px] border-l-accent bg-th px-3.5 py-2.5 lg:flex-row lg:items-center lg:gap-4">
				<p class="m-0 min-w-0 flex-1 text-sm leading-snug text-ink lg:truncate">
					<strong class="mr-1.5 font-semibold text-accent">{narLead}</strong>
					{narText}
				</p>
				<span class="shrink-0 font-mono text-xs whitespace-nowrap text-dim">
					Main-thread JS on load: <strong class="font-semibold text-accent">0 ms</strong> · Elapsed: <strong class="font-semibold text-ink">{elapsed}</strong>
				</span>
			</div>

			<div class="mb-3 flex flex-wrap items-center gap-2.5">
				<button
					type="button"
					class="inline-flex cursor-pointer items-center gap-2 border-[1.5px] border-ink bg-ink px-3.5 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-paper transition hover:border-accent hover:bg-accent hover:text-accent-ink"
					onClick$={lazy$((event: MouseEvent) => {
						const root = getRootFromEvent(event);
						const s: LifecycleSignals = { phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText };
						const metrics = readLiveMetrics();
						resetState(root, s, metrics, `HTML & KBP state painted (${metrics.ttfbLabel}) with 0 B of component JS executed.`);

						scheduleTimer(
							root,
							() => {
								ctrState.value = 'fetching';
								phase.value = 1;
								playX.value = 405;
								elapsed.value = metrics.prefetchTimeLabel;
								narLead.value = 'Prefetching:';
								narText.value = `Prefetcher loaded ${metrics.chunkPath} (${metrics.sizeLabel}) off the main thread.`;
								scheduleTimer(
									root,
									() => {
										if (ctrState.value === 'fetching') {
											ctrState.value = 'cached';
											playX.value = 490;
											narLead.value = 'Cached:';
											narText.value = `${metrics.chunkPath} (${metrics.sizeLabel}) is cached and ready. Still 0 ms run on the main thread.`;
											appendLog(metrics.prefetchTimeLabel, 'Prefetch', 'Cached ', metrics.chunkPath, ` (${metrics.sizeLabel}, not executed yet)`, metrics.fetchNetLabel, false);
										}
									},
									220,
								);
							},
							650,
						);

						scheduleTimer(
							root,
							() => {
								executeCard(s, ctrState, 'CounterCard', count, true);
							},
							1650,
						);
					})}>
					<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true" class="fill-current">
						<polygon points="1,0.5 9.5,5 1,9.5" />
					</svg>
					Play walkthrough
				</button>
				<button
					type="button"
					class="cursor-pointer border-[1.5px] border-ink bg-paper px-3.5 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-ink transition hover:bg-th"
					onClick$={lazy$((event: MouseEvent) => {
						const root = getRootFromEvent(event);
						const s: LifecycleSignals = { phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText };
						resetState(root, s, readLiveMetrics(), 'HTML & KBP painted with 0 B component JS executed. Play walkthrough, or hover and click.');
					})}>
					Reset
				</button>
			</div>

			<div class="grid grid-cols-1 items-start gap-5.5 lg:grid-cols-[minmax(0,1fr)_300px]">
				<div class="overflow-x-auto border border-ink bg-paper px-1.5 pt-2 pb-1">
					<svg
						class="td block w-full min-w-[600px]"
						viewBox="0 0 700 296"
						role="img"
						aria-label="Lifecycle diagram showing four lanes: Browser page, Background prefetch, Service Worker cache, and Main thread JS. Main thread JS stays at zero during page load and prefetch, and runs only when the user clicks.">
						<text class="rl" x="12" y="56">
							Browser page
						</text>
						<text class="rs" x="12" y="71">
							HTML + KBP state
						</text>
						<line class="idle" x1="170" y1="66" x2="684" y2="66" />

						<line class="sep" x1="8" y1="92" x2="692" y2="92" />
						<text class="rl" x="12" y="116">
							Background prefetch
						</text>
						<text class="rs" x="12" y="131">
							Web Worker (off-thread)
						</text>
						<line class="idle" x1="170" y1="126" x2="684" y2="126" />

						<line class="sep" x1="8" y1="152" x2="692" y2="152" />
						<text class="rl" x="12" y="176">
							Module / SW cache
						</text>
						<text class="rs" x="12" y="191">
							ready for instant run
						</text>
						<line class="idle" x1="170" y1="186" x2="684" y2="186" />

						<line class="sep" x1="8" y1="212" x2="692" y2="212" />
						<text class="rl" x="12" y="236">
							Main thread JS
						</text>
						<text class="rs" x="12" y="251">
							component code run
						</text>
						<line class="idle" x1="170" y1="246" x2="684" y2="246" />

						<line class="evl" x1="205" y1="30" x2="205" y2="266" />
						<text class="kd" x="205" y="16" text-anchor="middle">
							1. LOAD
						</text>
						<text class="tt" x="205" y="28" text-anchor="middle">
							HTML + KBP
						</text>

						<line class="evl" x1="365" y1="30" x2="365" y2="266" />
						<text class="kd" x="365" y="16" text-anchor="middle">
							2. IDLE / HOVER
						</text>
						<text class="tt" x="365" y="28" text-anchor="middle">
							prefetch
						</text>

						<line class="evl" x1="565" y1="30" x2="565" y2="266" />
						<text class="kd" x="565" y="16" text-anchor="middle">
							3. CLICK
						</text>
						<text class="tt" x="565" y="28" text-anchor="middle">
							execute
						</text>

						<rect class="cache" x="172" y="48" width="46" height="22" />
						<text class="lab" x="195" y="63" text-anchor="middle">
							HTML
						</text>
						<path class="wv" d="M218 59H684" />
						<text class="lab" x="230" y="52">
							Page painted &amp; visible
						</text>

						<g display={phase.value >= 1 ? 'inline' : 'none'}>
							<rect class="pf td-in" x="344" y="108" width="146" height="22" />
							<text class="lab" x="417" y="123" text-anchor="middle">
								fetch ({chunkSize})
							</text>
						</g>
						<g display={phase.value >= 1 ? 'none' : 'inline'}>
							<text class="lab" x="352" y="114">
								waiting for idle or hover...
							</text>
						</g>

						<g display={ctrState.value === 'cached' || ctrState.value === 'executed' || bagState.value === 'cached' || bagState.value === 'executed' ? 'inline' : 'none'}>
							<rect class="cache td-in" x="490" y="168" width="194" height="22" />
							<text class="lab" x="500" y="183">
								Cached &amp; ready
							</text>
						</g>

						<path class="wx" d="M170 246H560" />
						<text class="labx" x="225" y="238">
							0 B component JS executed on load
						</text>
						<g display={phase.value >= 2 ? 'inline' : 'none'}>
							<rect class="exec td-in" x="560" y="226" width="54" height="20" />
							<text class="labx" x="587" y="240" text-anchor="middle">
								run
							</text>
							<path class="wx" d="M614 246H684" />
							<text class="lab" x="622" y="238">
								0 ms net
							</text>
						</g>
						<g display={phase.value >= 2 ? 'none' : 'inline'}>
							<path class="wx" d="M560 246H684" />
						</g>

						<line class="ph" x1="0" y1="30" x2="0" y2="266" style={`transform: translateX(${playX.value}px)`} />
						<line class="ax" x1="170" y1="276" x2="684" y2="276" />
						<text class="tt" x="170" y="290">
							0 s
						</text>
						<text class="tt" x="425" y="290" text-anchor="middle">
							time -&gt;
						</text>
						<text class="tt" x="684" y="290" text-anchor="end">
							now
						</text>
					</svg>
				</div>

				<aside aria-label="Interactive demo" class="max-w-[520px] border-[1.5px] border-ink lg:max-w-none">
					<div class="flex justify-between gap-2 bg-ink px-3 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-paper">
						<span>Try it live</span>
						<span class="font-mono text-[0.7rem] font-normal normal-case opacity-80">hover = prefetch · click = run</span>
					</div>

					<div class="border-b border-rule p-3">
						<div class="mb-2 flex items-center gap-2 text-sm font-semibold text-ink">
							<span>CounterCard</span>
							<span class={BADGE_CLASS} data-s={ctrState.value}>
								{ctrState.value === 'idle' ? 'HTML only' : ctrState.value === 'fetching' ? 'Prefetching...' : ctrState.value === 'cached' ? 'Cached (not run)' : 'Executed (0 ms)'}
							</span>
						</div>
						<button
							type="button"
							class={ACTION_BTN_CLASS}
							onPointerEnter$={lazy$((event: PointerEvent) => {
								prefetchCard(getRootFromEvent(event), { phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText }, ctrState);
							})}
							onFocus$={lazy$(() => {
								focusCard({ phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText }, ctrState);
							})}
							onClick$={lazy$(() => {
								executeCard({ phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText }, ctrState, 'CounterCard', count, true);
							})}>
							Increment{' '}
							<strong class="font-mono text-base font-medium">
								{count} / {doubled}
							</strong>
						</button>
						<div class="mt-2.5 font-mono text-[0.7rem] text-dim">
							KBP state: <strong class="font-medium text-accent">4B 4C 56 41</strong> <span class="text-ink">{kbpHex}</span>
						</div>
					</div>

					<div class="p-3">
						<div class="mb-2 flex items-center gap-2 text-sm font-semibold text-ink">
							<span>Add to bag</span>
							<span class={BADGE_CLASS} data-s={bagState.value}>
								{bagState.value === 'idle' ? 'HTML only' : bagState.value === 'fetching' ? 'Prefetching...' : bagState.value === 'cached' ? 'Cached (not run)' : 'Executed (0 ms)'}
							</span>
						</div>
						<button
							type="button"
							class={ACTION_BTN_CLASS}
							onPointerEnter$={lazy$((event: PointerEvent) => {
								prefetchCard(getRootFromEvent(event), { phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText }, bagState);
							})}
							onFocus$={lazy$(() => {
								focusCard({ phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText }, bagState);
							})}
							onClick$={lazy$(() => {
								executeCard(
									{ phase, playX, ctrState, bagState, count, bagCount, kbpHex, elapsed, chunkLabel, chunkSize, narLead, narText },
									bagState,
									'Add to bag',
									bagCount,
									false,
								);
							})}>
							Add to bag <strong class="font-mono text-base font-medium">{bagCount}</strong>
						</button>
						<div class="mt-2.5 font-mono text-[0.7rem] text-dim">
							Chunk: <strong class="font-medium text-ink">{chunkLabel}</strong> · {chunkSize}
						</div>
					</div>
				</aside>
			</div>

			<div data-lifecycle-log-wrap class="mt-4 h-[180px] overflow-y-auto border border-ink">
				<table class="w-full table-fixed border-collapse text-sm">
					<thead>
						<tr>
							<th class="sticky top-0 z-1 w-[84px] border-b border-ink bg-th px-2.5 py-1.5 text-left text-xs font-semibold uppercase tracking-[0.06em] text-ink">Time</th>
							<th class="sticky top-0 z-1 w-[96px] border-b border-ink bg-th px-2.5 py-1.5 text-left text-xs font-semibold uppercase tracking-[0.06em] text-ink">Phase</th>
							<th class="sticky top-0 z-1 border-b border-ink bg-th px-2.5 py-1.5 text-left text-xs font-semibold uppercase tracking-[0.06em] text-ink">What happened</th>
							<th class="sticky top-0 z-1 w-[124px] border-b border-ink bg-th px-2.5 py-1.5 text-left text-xs font-semibold uppercase tracking-[0.06em] text-ink">Network wait</th>
						</tr>
					</thead>
					<tbody data-lifecycle-log>
						<tr>
							<td class="border-b border-rule px-2.5 py-1.5 font-mono text-xs">0.00 s</td>
							<td class="border-b border-rule px-2.5 py-1.5 font-semibold text-ink">Load</td>
							<td class="border-b border-rule px-2.5 py-1.5">HTML + KBP state painted (0 B component JS executed)</td>
							<td class="border-b border-rule px-2.5 py-1.5 font-mono text-xs whitespace-nowrap">SSR stream</td>
						</tr>
					</tbody>
				</table>
			</div>
		</Sheet>
	);
};

export default LifecycleSheet;
