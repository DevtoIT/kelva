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
				Because zero component JavaScript runs on page load, the main thread stays clear during paint and interaction. Measured on this site with Lighthouse 13.9 (Desktop and
				Mobile <code class="bg-th px-1 text-[0.85em]">Slow 4G</code> + <code class="bg-th px-1 text-[0.85em]">4x CPU</code> both score 100 / 100 / 100 / 100):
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
				<span>Marks at 0, 50, 90, 100 (pass band highlighted). Measured on this site (Desktop and Mobile).</span>
				<a href="https://pagespeed.web.dev/analysis?url=https://kelva.dev/" target="_blank" rel="noopener noreferrer" class="font-semibold text-ink underline hover:text-accent">
					Run it yourself on PageSpeed Insights &rarr;
				</a>
			</div>

			<div class="mb-7 grid grid-cols-2 border border-ink md:grid-cols-5">
				<div class="border-r border-b border-rule px-3 py-2.5 md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">LCP</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.3 s</strong>
					<span class="text-xs text-dim">Desktop · 1.0 s mobile</span>
				</div>
				<div class="border-b border-rule px-3 py-2.5 md:border-r md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">FCP</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.3 s</strong>
					<span class="text-xs text-dim">Desktop · 1.0 s mobile</span>
				</div>
				<div class="border-r border-b border-rule px-3 py-2.5 md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">Speed Index</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.4 s</strong>
					<span class="text-xs text-dim">Desktop · 1.0 s mobile</span>
				</div>
				<div class="border-b border-rule px-3 py-2.5 md:border-r md:border-b-0">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">CLS</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0.000</strong>
					<span class="text-xs text-dim">Desktop &amp; mobile</span>
				</div>
				<div class="col-span-2 px-3 py-2.5 md:col-span-1">
					<span class="block text-[0.6875rem] font-semibold uppercase tracking-[0.07em] text-dim">TBT</span>
					<strong class="my-0.5 block font-mono text-lg font-semibold text-accent">0 ms</strong>
					<span class="text-xs text-dim">Desktop &amp; mobile</span>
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
							? 'kelvac inspect https://kelva.dev/'
							: tab.value === 'timeline'
								? 'kelvac inspect https://kelva.dev/ (timeline)'
								: tab.value === 'ci'
									? 'kelvac --json inspect https://kelva.dev/ | jq -e ...'
									: 'kelvac inspect diff before.json after.json'}
					</strong>
					<span>FlightRecord v1</span>
				</div>

				<pre id="inspect-panel-report" role="tabpanel" hidden={tab.value !== 'report'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-accent select-none">$</span>
					{` kelvac inspect https://kelva.dev/

`}
					<span class="font-semibold text-sy-fn">VITALS &amp; MAIN THREAD</span>
					{'\n  TTFB           77.8 ms   (HTTP 200, zstd)\n  FP / FCP      560.0 ms / 560.0 ms\n  LCP           560.0 ms   h1.m-0.max-w-[16em]\n  CLS              '}
					<span class="font-semibold text-ok">0.000</span>
					{'\n  TBT             '}
					<span class="font-semibold text-ok">0.0 ms</span>
					{'\n  Console/CSP   '}
					<span class="font-semibold text-ok">0 errors, 0 warnings, 0 CSP reports</span>
					{'\n\n'}
					<span class="font-semibold text-sy-fn">PHASE TRAFFIC</span>
					{'\n  Phase                   Origin reqs  Cache/SW  Wire bytes  Ext JS  JS used\n  1. Navigation -> FCP              4         0     79.1 KB     '}
					<span class="font-semibold text-ok">0 B</span>
					{'        -\n  2. FCP -> window.load             '}
					<span class="font-semibold text-ok">0</span>
					{'         0         '}
					<span class="font-semibold text-ok">0 B</span>
					{
						'      0 B        -\n  3. Post-load idle                 5         0     10.2 KB  10.2 KB        -\n  Total                             9         0     89.3 KB  10.2 KB        -\n\n'
					}
					<span class="font-semibold text-sy-fn">RESOURCES &amp; DUPLICATES</span>
					{'\n  Unique URLs: 9 | Duplicate origin fetches: '}
					<span class="font-semibold text-ok">0</span>
					{'\n  Memory at end: 731.6 KB JS heap | 1467 DOM nodes | 19 JS listeners'}
				</pre>

				<pre id="inspect-panel-timeline" role="tabpanel" hidden={tab.value !== 'timeline'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="font-semibold text-sy-fn">TIMELINE</span>
					{` (fast · 1280x800)
  [    3.1 ms] GET / -> 200 (22886 B wire, zstd)
  [   84.6 ms] GET /_kv/style.D3c__kmR.css -> 200 (7417 B wire, br)  `}
					<span class="text-dim">kelva: stylesheet</span>
					{
						'\n  [   84.7 ms] GET /_kv/geist-latin-wght-normal.BQdwXu15.woff2 -> 200 (28475 B)\n  [  520.4 ms] GET /_kv/geist-mono-latin-wght-normal.E5rQOB5N.woff2 -> 200 (22258 B)\n  [  560.0 ms] '
					}
					<span class="font-semibold text-ok">PAINT FP, FCP, LCP (h1.m-0.max-w-[16em])</span>
					{'\n  [  610.2 ms] EVENT window.load\n  [  619.2 ms] GET /_kv/nav.BZ1jT8gk.js -> 200 (10455 B wire, br)  '}
					<span class="text-dim">kelva: nav (post-load)</span>
					{'\n  [  645.1 ms] GET /_kv/prefetch-manifest.json -> 200 (705 B wire, br)  '}
					<span class="text-dim">kelva: prefetch-manifest</span>
				</pre>

				<pre id="inspect-panel-ci" role="tabpanel" hidden={tab.value !== 'ci'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-dim">{'# Enforce your own performance budgets in CI using --json + jq\n'}</span>
					<span class="text-accent select-none">$</span>
					{` kelvac --json inspect https://kelva.dev/ | \\
    jq -e '`}
					<span class="font-semibold text-ok">.vitals.cls &lt;= 0.05</span>
					{'\n       and '}
					<span class="font-semibold text-ok">.vitals.tbt_ms == 0</span>
					{'\n       and '}
					<span class="font-semibold text-ok">.summary.duplicate_origin_fetches == 0</span>
					{'\n       and '}
					<span class="font-semibold text-ok">.vitals.console_errors == 0</span>
					{`'\n\n`}
					<span class="font-semibold text-ok">true</span>
					{'  '}
					<span class="text-dim">(exit 0)</span>
				</pre>

				<pre id="inspect-panel-diff" role="tabpanel" hidden={tab.value !== 'diff'} class="m-0 overflow-x-auto px-4 py-3.5 font-mono text-xs leading-relaxed text-body">
					<span class="text-accent select-none">$</span>
					{' kelvac inspect diff before.json after.json\n\n'}
					<span class="font-semibold text-sy-fn">DIFF</span>
					{'  before.json  ->  after.json   (fast · 1280x800)\n  Ext JS -> FCP      10.6 KB  ->     0 B     '}
					<span class="font-semibold text-ok">-10.6 KB</span>
					{'  '}
					<span class="text-dim">(nav deferred post-load)</span>
					{'\n  FCP -> load reqs         5  ->       0     '}
					<span class="font-semibold text-ok">-5</span>
					{'\n  Prefetch manifest   5.0 KB  ->   705 B     '}
					<span class="font-semibold text-ok">-86%</span>
					{'  '}
					<span class="text-dim">(prefetch-manifest.json)</span>
					{'\n  Critical chain          18  ->       7     '}
					<span class="font-semibold text-ok">-11 reqs</span>
					{'\n  CLS                  0.001  ->   0.000     '}
					<span class="font-semibold text-ok">-0.001</span>
					{'\n  TBT                 0.0 ms  ->  0.0 ms      0.0 ms'}
				</pre>
			</div>
		</Sheet>
	);
};

export default PerformanceSheet;
