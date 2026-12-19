import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';

import { TAB_BTN_CLASS } from '~/components/home/CompilerSheet/data';
import { SectionHeading } from '~/components/SectionHeading';
import { Sheet } from '~/components/Sheet';

import '~/diagrams.css';

const ScoreBar: Component = () => (
	<svg viewBox="0 0 200 18" preserveAspectRatio="none" aria-hidden="true" class="score-bar block h-[18px] w-full overflow-visible">
		<rect class="band" x="0" y="6" width="180" height="8" />
		<rect class="good" x="180" y="6" width="20" height="8" />
		<line class="bar" x1="0" y1="6" x2="200" y2="6" />
		<line class="bar" x1="0" y1="14" x2="200" y2="14" />
		<line class="bar" x1="0" y1="2" x2="0" y2="16" />
		<line class="bar" x1="100" y1="3" x2="100" y2="15" />
		<line class="bar" x1="180" y1="2" x2="180" y2="16" />
		<line class="bar" x1="200" y1="2" x2="200" y2="16" />
		<polygon class="mk" points="196,0 200,6 200,0" />
	</svg>
);

export const PerformanceSheet: Component = () => {
	const tab = signal('report');

	return (
		<Sheet
			id="performance"
			ariaLabel="Performance and kelvac inspect"
			headerLeft="Kelva · Performance & Visibility"
			headerRight="PageSpeed Insights & kelvac inspect"
			footerLeft="Kelva"
			footerRight="Page 5 · Performance & inspect"
			contentAuto>
			<SectionHeading number="04">Performance: built for 100 / 100 / 100 / 100</SectionHeading>
			<p class="mb-4 text-base leading-relaxed text-body">
				Because zero component JavaScript runs on page load, the main thread stays clear during paint and interaction. Placeholder lab figures below under{' '}
				<code class="bg-th px-1 text-[0.85em]">slow-3g</code> and <code class="bg-th px-1 text-[0.85em]">4x CPU</code>:
			</p>

			<div class="mt-2 grid grid-cols-2 border-[1.5px] border-ink md:grid-cols-4">
				<div class="border-r border-b border-ink p-3 md:border-b-0">
					<div class="text-xs font-semibold uppercase tracking-[0.08em] text-dim">Performance</div>
					<div class="my-1 text-[2.75rem] leading-none font-semibold tracking-tight text-ink tabular-nums md:text-[3.25rem]">
						100<span class="ml-0.5 font-mono text-xs font-medium text-dim">/100</span>
					</div>
					<ScoreBar />
				</div>
				<div class="border-b border-ink p-3 md:border-r md:border-b-0">
					<div class="text-xs font-semibold uppercase tracking-[0.08em] text-dim">Accessibility</div>
					<div class="my-1 text-[2.75rem] leading-none font-semibold tracking-tight text-ink tabular-nums md:text-[3.25rem]">
						100<span class="ml-0.5 font-mono text-xs font-medium text-dim">/100</span>
					</div>
					<ScoreBar />
				</div>
				<div class="border-r border-ink p-3">
					<div class="text-xs font-semibold uppercase tracking-[0.08em] text-dim">Best practices</div>
					<div class="my-1 text-[2.75rem] leading-none font-semibold tracking-tight text-ink tabular-nums md:text-[3.25rem]">
						100<span class="ml-0.5 font-mono text-xs font-medium text-dim">/100</span>
					</div>
					<ScoreBar />
				</div>
				<div class="p-3">
					<div class="text-xs font-semibold uppercase tracking-[0.08em] text-dim">SEO</div>
					<div class="my-1 text-[2.75rem] leading-none font-semibold tracking-tight text-ink tabular-nums md:text-[3.25rem]">
						100<span class="ml-0.5 font-mono text-xs font-medium text-dim">/100</span>
					</div>
					<ScoreBar />
				</div>
			</div>

			<div class="mt-2 mb-4 flex flex-wrap justify-between gap-x-5 gap-y-2 text-[0.8125rem] text-dim">
				<span>Marks at 0, 50, 90, 100 (pass band highlighted). Placeholder values.</span>
				<a href="https://pagespeed.web.dev/" target="_blank" rel="noopener noreferrer" class="font-semibold text-ink underline hover:text-accent">
					Run it yourself on PageSpeed Insights &rarr;
				</a>
			</div>

			<div class="mb-7 grid grid-cols-2 border border-ink md:grid-cols-5">
				<div class="border-r border-b border-rule px-3 py-2.5 md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">LCP</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.61 s</strong>
					<span class="text-xs text-dim">Largest paint</span>
				</div>
				<div class="border-b border-rule px-3 py-2.5 md:border-r md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">FCP</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.40 s</strong>
					<span class="text-xs text-dim">First paint</span>
				</div>
				<div class="border-r border-b border-rule px-3 py-2.5 md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">INP</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">24 ms</strong>
					<span class="text-xs text-dim">Click latency</span>
				</div>
				<div class="border-b border-rule px-3 py-2.5 md:border-r md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">CLS</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.000</strong>
					<span class="text-xs text-dim">Layout shift</span>
				</div>
				<div class="col-span-2 px-3 py-2.5 md:col-span-1">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">TBT</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0 ms</strong>
					<span class="text-xs text-dim">Blocking time</span>
				</div>
			</div>

			<SectionHeading id="inspect" number="05">
				Built-in visibility: <code class="text-[0.88em]">kelvac inspect</code>
			</SectionHeading>
			<p class="mb-4 text-base leading-relaxed text-body">
				<code class="bg-th px-1 text-[0.85em]">kelvac inspect</code> drives local Chromium over CDP through a shaping proxy and maps every{' '}
				<code class="bg-th px-1 text-[0.85em]">/_kv/*</code> chunk and DOM slot back to your source files. No pass/fail heuristics, just factual JSON you can assert in CI.
			</p>

			<figure class="my-3.5 overflow-x-auto border border-ink px-3.5 py-2.5">
				<svg
					class="draw min-w-[600px]"
					viewBox="0 0 900 116"
					role="img"
					aria-label="kelvac inspect drives Chromium over CDP through a local shaping proxy to your page, using kelva-manifest.json to attribute chunks to source files.">
					<defs>
						<marker id="ar2" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
							<path d="M0 0L10 5L0 10z" class="fk" />
						</marker>
					</defs>
					<rect class="box" x="10" y="18" width="160" height="58" />
					<text class="t1" x="90" y="44" text-anchor="middle">
						kelvac inspect
					</text>
					<text class="sub" x="90" y="62" text-anchor="middle">
						--do scripted steps
					</text>
					<path class="ln" d="M170 47H238" marker-end="url(#ar2)" />
					<text class="sub" x="204" y="39" text-anchor="middle">
						CDP
					</text>
					<rect class="box" x="242" y="18" width="160" height="58" />
					<text class="t1" x="322" y="44" text-anchor="middle">
						Chromium
					</text>
					<text class="sub" x="322" y="62" text-anchor="middle">
						--network --cpu
					</text>
					<path class="ln" d="M402 47H470" marker-end="url(#ar2)" />
					<rect class="box" x="474" y="18" width="160" height="58" />
					<text class="t1" x="554" y="44" text-anchor="middle">
						Local proxy
					</text>
					<text class="sub" x="554" y="62" text-anchor="middle">
						exact wire bytes
					</text>
					<path class="ln" d="M634 47H702" marker-end="url(#ar2)" />
					<rect class="boxa" x="706" y="18" width="184" height="58" />
					<text class="t1" x="798" y="44" text-anchor="middle">
						Target URL
					</text>
					<text class="sub" x="798" y="62" text-anchor="middle">
						local or staging
					</text>
					<text class="sub" x="10" y="100" text-anchor="start">
						+ kelva-manifest.json source attribution
					</text>
				</svg>
			</figure>

			<div
				class="flex flex-wrap border-b-[1.5px] border-ink"
				role="tablist"
				aria-label="kelvac inspect output"
				onKeyDown$={lazy$((event: KeyboardEvent) => {
					const tablist = event.currentTarget as HTMLElement | null;
					if (!tablist) {
						return;
					}
					const tabs = Array.from(tablist.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
					const current = tabs.indexOf(event.target as HTMLButtonElement);
					if (current === -1) {
						return;
					}
					let next = -1;
					if (event.key === 'ArrowRight') {
						next = (current + 1) % tabs.length;
					} else if (event.key === 'ArrowLeft') {
						next = (current - 1 + tabs.length) % tabs.length;
					} else if (event.key === 'Home') {
						next = 0;
					} else if (event.key === 'End') {
						next = tabs.length - 1;
					}
					if (next !== -1) {
						event.preventDefault();
						tabs[next]?.focus();
						tabs[next]?.click();
					}
				})}>
				<button
					type="button"
					role="tab"
					aria-controls="inspect-panel-report"
					aria-selected={tab.value === 'report' ? 'true' : 'false'}
					tabIndex={tab.value === 'report' ? 0 : -1}
					class={TAB_BTN_CLASS}
					onClick$={lazy$(() => {
						tab.value = 'report';
					})}>
					Report
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="inspect-panel-timeline"
					aria-selected={tab.value === 'timeline' ? 'true' : 'false'}
					tabIndex={tab.value === 'timeline' ? 0 : -1}
					class={TAB_BTN_CLASS}
					onClick$={lazy$(() => {
						tab.value = 'timeline';
					})}>
					Timeline
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="inspect-panel-ci"
					aria-selected={tab.value === 'ci' ? 'true' : 'false'}
					tabIndex={tab.value === 'ci' ? 0 : -1}
					class={TAB_BTN_CLASS}
					onClick$={lazy$(() => {
						tab.value = 'ci';
					})}>
					CI budget
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="inspect-panel-diff"
					aria-selected={tab.value === 'diff' ? 'true' : 'false'}
					tabIndex={tab.value === 'diff' ? 0 : -1}
					class={TAB_BTN_CLASS}
					onClick$={lazy$(() => {
						tab.value = 'diff';
					})}>
					Diff
				</button>
			</div>

			<div class="border-[1.5px] border-t-0 border-ink bg-code">
				<div class="flex flex-wrap justify-between gap-3 border-b border-rule bg-th px-3.5 py-2 font-mono text-xs text-dim">
					<strong class="font-medium text-ink">
						{tab.value === 'report'
							? 'kelvac inspect http://127.0.0.1:3000/store/shoes --network slow-3g --cpu 4'
							: tab.value === 'timeline'
								? 'kelvac inspect http://127.0.0.1:3000/store/shoes --trace ./trace.json'
								: tab.value === 'ci'
									? 'kelvac --json inspect https://staging.example.com/ --network fast-4g | jq -e ...'
									: 'kelvac inspect diff before.json after.json'}
					</strong>
					<span>FlightRecord v1</span>
				</div>

				<pre id="inspect-panel-report" role="tabpanel" hidden={tab.value !== 'report'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-accent select-none">$</span>
					{` kelvac inspect http://127.0.0.1:3000/store/shoes --network slow-3g --cpu 4 \\
    --do "wait load" --do "hover button#add-to-bag" --do "click button#add-to-bag"

`}
					<span class="font-semibold text-sy-fn">VITALS</span>
					{'\n  TTFB 42 ms · FCP 404 ms · LCP 612 ms (h1.title) · CLS 0.000 · TBT '}
					<span class="font-semibold text-ok">0 ms</span>
					{' · INP 24 ms\n\n'}
					<span class="font-semibold text-sy-fn">PHASE TRAFFIC</span>
					{'     origin   sw/cache      wire    ext JS   JS used\n  pre_fcp              1          0    6.4 KB         '}
					<span class="font-semibold text-ok">0</span>
					{'         -\n  fcp_to_load          1          0    2.1 KB         0         -\n  post_load_idle       2          0    1.1 KB         2        0%   '}
					<span class="text-dim">(worker prefetch)</span>
					{'\n  step 2 hover         1          0    0.5 KB         1        0%   '}
					<span class="text-dim">(intent prefetch)</span>
					{'\n  step 3 click         '}
					<span class="font-semibold text-ok">0</span>
					{'          '}
					<span class="font-semibold text-ok">1</span>
					{'       '}
					<span class="font-semibold text-ok">0 B</span>
					{'         0       94%   '}
					<span class="text-dim">(ran from SW cache)</span>
				</pre>

				<pre id="inspect-panel-timeline" role="tabpanel" hidden={tab.value !== 'timeline'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="font-semibold text-sy-fn">TIMELINE</span>
					{` (manifest attribution from kelva-manifest.json)
   +42 ms  stream    chunk 1/2  3.8 KB   web/src/routes/store/[slug].tsx
  +404 ms  paint     FCP                 0 external JS files before FCP
  +612 ms  paint     LCP                 h1.title
  +940 ms  prefetch  GET /_kv/ctr_h0.js  412 B · Worker · CounterCard/index.tsx:7
 +1800 ms  hover     GET /_kv/bag_h1.js  460 B · Worker · AddToBag/index.tsx:12
 +2410 ms  click     button#add-to-bag   `}
					<span class="font-semibold text-ok">SW cache hit · 0 ms network · 1.8 ms exec</span>
				</pre>

				<pre id="inspect-panel-ci" role="tabpanel" hidden={tab.value !== 'ci'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-dim">{'# Enforce your own performance budgets in CI using --json + jq\n'}</span>
					<span class="text-accent select-none">$</span>
					{` kelvac --json inspect https://staging.example.com/ --network fast-4g | \\
    jq -e '`}
					<span class="font-semibold text-ok">.vitals.cls &lt;= 0.05</span>
					{'\n       and '}
					<span class="font-semibold text-ok">.phases.pre_fcp.external_js_files == 0</span>
					{`\n       and (.resources | all(.origin_hits <= 1))'\n\n`}
					<span class="font-semibold text-ok">true</span>
					{'  '}
					<span class="text-dim">(exit 0)</span>
				</pre>

				<pre id="inspect-panel-diff" role="tabpanel" hidden={tab.value !== 'diff'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-accent select-none">$</span>
					{' kelvac inspect diff before.json after.json\n\n'}
					<span class="font-semibold text-sy-fn">DIFF</span>
					{'  before.json  ->  after.json   (slow-3g · cpu 4x)\n  LCP                  640 ms   ->   612 ms   '}
					<span class="font-semibold text-ok">-28 ms</span>
					{'\n  TBT                    0 ms   ->     0 ms      0 ms\n  pre_fcp ext JS            0   ->        0      0\n  step 3 click wire    460 B    ->      0 B   '}
					<span class="font-semibold text-ok">-460 B</span>
					{'  '}
					<span class="text-dim">(now prefetched on hover)</span>
				</pre>
			</div>
		</Sheet>
	);
};

export default PerformanceSheet;
