import type { Component } from '@kelva/core';

import { lazy$, onMountClient, signal } from '@kelva/core';

import { SectionHeading } from '~/components/SectionHeading';
import { Sheet } from '~/components/Sheet';
import { getMappingKey, getMappingText, RS_MAP, TAB_BTN_CLASS, updateConnector } from './data';

const LINE_BASE = 'flex border-l-[3px] border-transparent pr-2.5 font-mono text-xs leading-[1.85] text-body data-[on=true]:border-accent data-[on=true]:bg-accent-tint';
const LINE_CLICK = `${LINE_BASE} w-full cursor-pointer border-0 border-l-[3px] bg-transparent p-0 pr-2.5 text-left`;
const LINE_NO = 'inline-block w-9 shrink-0 pr-2.5 text-right text-dim select-none';
const LINE_CODE = 'min-w-0 flex-1 pl-[3ch] -indent-[3ch] whitespace-pre-wrap break-words';

export const CompilerSheet: Component = () => {
	const mode = signal('rs');
	const line = signal(7);
	const noteKey = signal('TSX 7 -> Rust 6-7');
	const noteText = signal('lazy$() handler leaves the server and becomes chunk id "counter#h0".');

	onMountClient(
		() => {
			let disposed = false;
			const sync = () => {
				if (!disposed) {
					updateConnector(mode.value, line.value);
				}
			};
			requestAnimationFrame(sync);
			document.fonts?.ready.then(sync);
			window.addEventListener('resize', sync);
			return () => {
				disposed = true;
				window.removeEventListener('resize', sync);
			};
		},
		{ trigger: 'visible' },
	);

	return (
		<Sheet
			id="compiler"
			ariaLabel="Polyglot compiler"
			headerLeft="Kelva · Compiler & Plugins"
			headerRight="TSX to streaming SSR-IR to any backend"
			footerLeft="Kelva"
			footerRight="Page 3 · Polyglot compiler"
			contentAuto>
			<SectionHeading number="02">Polyglot compiler: one TSX source, any server language</SectionHeading>
			<p class="mb-4 text-base leading-relaxed text-body">
				<code class="bg-th px-1 text-[0.85em]">kelvac</code> does not hardcode a single backend. It lowers TSX and MDX into a typed streaming{' '}
				<strong class="font-semibold text-ink">SSR-IR</strong>, then talks to two stdio JSON plugins so you can generate native views for Rust, Go, Zig, C++, or wire into any HTTP
				framework.
			</p>

			<div class="mt-3.5 flex flex-wrap items-center justify-between gap-2.5">
				<span class="text-sm text-dim">
					Hover or click a TSX line to trace how <code class="bg-th px-1 text-[0.85em]">kelvac</code> lowers it.
				</span>
				<div
					class="flex flex-wrap border-b-[1.5px] border-ink"
					role="tablist"
					aria-label="Target output"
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
						aria-controls="compiler-panel-rs"
						aria-selected={mode.value === 'rs' ? 'true' : 'false'}
						tabIndex={mode.value === 'rs' ? 0 : -1}
						class={TAB_BTN_CLASS}
						onClick$={lazy$(() => {
							mode.value = 'rs';
							noteKey.value = getMappingKey('rs', line.value);
							noteText.value = getMappingText('rs', line.value);
							requestAnimationFrame(() => updateConnector('rs', line.value));
						})}>
						Rust · ViewPlugin
					</button>
					<button
						type="button"
						role="tab"
						aria-controls="compiler-panel-ir"
						aria-selected={mode.value === 'ir' ? 'true' : 'false'}
						tabIndex={mode.value === 'ir' ? 0 : -1}
						class={TAB_BTN_CLASS}
						onClick$={lazy$(() => {
							mode.value = 'ir';
							noteKey.value = getMappingKey('ir', line.value);
							noteText.value = getMappingText('ir', line.value);
							requestAnimationFrame(() => updateConnector('ir', line.value));
						})}>
						SSR-IR · Plugin input (Go, Zig, C++...)
					</button>
				</div>
			</div>

			<div class="relative mt-2.5 grid grid-cols-1 lg:grid-cols-[minmax(0,1fr)_44px_minmax(0,1.22fr)]">
				<div class="min-w-0 border-[1.5px] border-ink bg-code">
					<div class="flex items-center justify-between gap-2.5 border-b border-ink bg-th px-3 py-1.5 text-xs font-semibold uppercase tracking-[0.07em] text-ink">
						<span>Input · Counter.tsx</span>
						<span class="font-mono text-xs font-normal tracking-normal normal-case text-dim">TypeScript / TSX</span>
					</div>
					<div
						class="overflow-x-auto py-2"
						data-compiler-ts
						onMouseOver$={lazy$((event: MouseEvent) => {
							const row = (event.target as Element | null)?.closest<HTMLElement>('[data-l]');
							const nextLine = row ? Number(row.dataset.l) : Number.NaN;
							if (!RS_MAP[nextLine] || nextLine === line.value) {
								return;
							}
							line.value = nextLine;
							noteKey.value = getMappingKey(mode.value, nextLine);
							noteText.value = getMappingText(mode.value, nextLine);
							updateConnector(mode.value, nextLine);
						})}
						onClick$={lazy$((event: MouseEvent) => {
							const row = (event.target as Element | null)?.closest<HTMLElement>('[data-l]');
							const nextLine = row ? Number(row.dataset.l) : Number.NaN;
							if (!RS_MAP[nextLine]) {
								return;
							}
							line.value = nextLine;
							noteKey.value = getMappingKey(mode.value, nextLine);
							noteText.value = getMappingText(mode.value, nextLine);
							updateConnector(mode.value, nextLine);
						})}>
						<div class={LINE_BASE} data-l="1">
							<span class={LINE_NO}>1</span>
							<span class={LINE_CODE}>
								<span class="font-semibold text-sy-kw">import</span> {'{ '}
								<span class="text-sy-fn">signal</span>, <span class="text-sy-fn">computed</span>, <span class="text-sy-fn">lazy$</span>
								{' } '}
								<span class="font-semibold text-sy-kw">from</span> <span class="text-sy-str">&apos;@kelva/core&apos;</span>
								{';'}
							</span>
						</div>
						<div class={LINE_BASE} data-l="2">
							<span class={LINE_NO}>2</span>
							<span class={LINE_CODE}> </span>
						</div>
						<button type="button" class={LINE_CLICK} data-l="3" data-on={line.value === 3 ? 'true' : 'false'} aria-pressed={line.value === 3 ? 'true' : 'false'}>
							<span class={LINE_NO}>3</span>
							<span class={LINE_CODE}>
								<span class="font-semibold text-sy-kw">export const</span> <span class="text-sy-fn">Counter</span> = () =&gt; {'{'}
							</span>
						</button>
						<button type="button" class={LINE_CLICK} data-l="4" data-on={line.value === 4 ? 'true' : 'false'} aria-pressed={line.value === 4 ? 'true' : 'false'}>
							<span class={LINE_NO}>4</span>
							<span class={LINE_CODE}>
								{'  '}
								<span class="font-semibold text-sy-kw">const</span> count = <span class="text-sy-fn">signal</span>(<span class="font-medium text-sy-num">0</span>);
							</span>
						</button>
						<button type="button" class={LINE_CLICK} data-l="5" data-on={line.value === 5 ? 'true' : 'false'} aria-pressed={line.value === 5 ? 'true' : 'false'}>
							<span class={LINE_NO}>5</span>
							<span class={LINE_CODE}>
								{'  '}
								<span class="font-semibold text-sy-kw">const</span> doubled = <span class="text-sy-fn">computed</span>(() =&gt; count.value *{' '}
								<span class="font-medium text-sy-num">2</span>);
							</span>
						</button>
						<div class={LINE_BASE} data-l="6">
							<span class={LINE_NO}>6</span>
							<span class={LINE_CODE}>
								{'  '}
								<span class="font-semibold text-sy-kw">return</span> (
							</span>
						</div>
						<button type="button" class={LINE_CLICK} data-l="7" data-on={line.value === 7 ? 'true' : 'false'} aria-pressed={line.value === 7 ? 'true' : 'false'}>
							<span class={LINE_NO}>7</span>
							<span class={LINE_CODE}>
								{'    '}
								<span class="font-semibold text-sy-tag">&lt;button</span> <span class="text-sy-attr">onClick$</span>={'{'}
								<span class="text-sy-fn">lazy$</span>(() =&gt; {'{ count.value += '}
								<span class="font-medium text-sy-num">1</span>
								{'; })'}
								{'}'}
								<span class="font-semibold text-sy-tag">&gt;</span>
							</span>
						</button>
						<button type="button" class={LINE_CLICK} data-l="8" data-on={line.value === 8 ? 'true' : 'false'} aria-pressed={line.value === 8 ? 'true' : 'false'}>
							<span class={LINE_NO}>8</span>
							<span class={LINE_CODE}>{'      {count} / {doubled}'}</span>
						</button>
						<button type="button" class={LINE_CLICK} data-l="9" data-on={line.value === 9 ? 'true' : 'false'} aria-pressed={line.value === 9 ? 'true' : 'false'}>
							<span class={LINE_NO}>9</span>
							<span class={LINE_CODE}>
								{'    '}
								<span class="font-semibold text-sy-tag">&lt;/button&gt;</span>
							</span>
						</button>
						<div class={LINE_BASE} data-l="10">
							<span class={LINE_NO}>10</span>
							<span class={LINE_CODE}>{'  );'}</span>
						</div>
						<div class={LINE_BASE} data-l="11">
							<span class={LINE_NO}>11</span>
							<span class={LINE_CODE}>{'};'}</span>
						</div>
					</div>
				</div>

				<div class="relative hidden lg:block" aria-hidden="true">
					<svg data-compiler-conn class="pointer-events-none absolute inset-0 h-full w-full overflow-visible" />
				</div>

				<div class="mt-3.5 min-w-0 border-[1.5px] border-ink bg-code lg:mt-0">
					<div class="flex items-center justify-between gap-2.5 border-b border-ink bg-th px-3 py-1.5 text-xs font-semibold uppercase tracking-[0.07em] text-ink">
						<span>{mode.value === 'rs' ? 'Output · views.gen.rs' : 'Intermediate · ir.json'}</span>
						<span class="font-mono text-xs font-normal tracking-normal normal-case text-dim">
							{mode.value === 'rs' ? 'kelvac-view-rs (Rust)' : 'stdio JSON input for Go / Zig / C++ plugins'}
						</span>
					</div>

					<div class="overflow-x-auto py-2" data-compiler-out>
						<div id="compiler-panel-rs" role="tabpanel" data-mode="rs" hidden={mode.value !== 'rs'}>
							<div class={LINE_BASE} data-r="1">
								<span class={LINE_NO}>1</span>
								<span class={LINE_CODE}>
									<span class="italic text-sy-cm">{'// Generated by kelvac-view-rs from SSR-IR'}</span>
								</span>
							</div>
							<div class={LINE_BASE} data-r="2" data-on={line.value === 3 ? 'true' : 'false'}>
								<span class={LINE_NO}>2</span>
								<span class={LINE_CODE}>
									<span class="font-semibold text-sy-kw">pub fn</span> <span class="text-sy-fn">render_counter</span>(ctx: &amp;<span class="font-semibold text-sy-kw">mut</span>{' '}
									<span class="font-medium text-sy-ty">SsrContext</span>) {'{'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="3" data-on={line.value === 4 ? 'true' : 'false'}>
								<span class={LINE_NO}>3</span>
								<span class={LINE_CODE}>
									{'  '}
									<span class="font-semibold text-sy-kw">let</span> s0 = ctx.kbp.<span class="text-sy-fn">alloc_f64_signal</span>(<span class="font-medium text-sy-num">0.0</span>
									);
								</span>
							</div>
							<div class={LINE_BASE} data-r="4" data-on={line.value === 5 ? 'true' : 'false'}>
								<span class={LINE_NO}>4</span>
								<span class={LINE_CODE}>
									{'  '}
									<span class="font-semibold text-sy-kw">let</span> s1 = ctx.kbp.<span class="text-sy-fn">alloc_f64_signal</span>(<span class="font-medium text-sy-num">0.0</span>
									);
								</span>
							</div>
							<div class={LINE_BASE} data-r="5" data-on={line.value === 5 ? 'true' : 'false'}>
								<span class={LINE_NO}>5</span>
								<span class={LINE_CODE}>
									{'  '}ctx.kbp.<span class="text-sy-fn">register_computed</span>(s1, <span class="text-sy-str">&quot;counter#c0&quot;</span>, &amp;[s0]);
								</span>
							</div>
							<div class={LINE_BASE} data-r="6" data-on={line.value === 7 ? 'true' : 'false'}>
								<span class={LINE_NO}>6</span>
								<span class={LINE_CODE}>
									{'  '}
									<span class="font-semibold text-sy-kw">let</span> n0 = ctx.<span class="text-sy-fn">next_node_id</span>();
								</span>
							</div>
							<div class={LINE_BASE} data-r="7" data-on={line.value === 7 ? 'true' : 'false'}>
								<span class={LINE_NO}>7</span>
								<span class={LINE_CODE}>
									{'  '}ctx.<span class="text-sy-fn">write_raw</span>(<span class="text-sy-str">{'b"<button data-kv-click=\\"counter#h0\\">"'}</span>);
								</span>
							</div>
							<div class={LINE_BASE} data-r="8" data-on={line.value === 8 ? 'true' : 'false'}>
								<span class={LINE_NO}>8</span>
								<span class={LINE_CODE}>
									{'  '}ctx.kbp.<span class="text-sy-fn">bind_text</span>(s0, n0); ctx.<span class="text-sy-fn">write_raw</span>(<span class="text-sy-str">b&quot; / &quot;</span>
									);
								</span>
							</div>
							<div class={LINE_BASE} data-r="9" data-on={line.value === 8 ? 'true' : 'false'}>
								<span class={LINE_NO}>9</span>
								<span class={LINE_CODE}>
									{'  '}ctx.kbp.<span class="text-sy-fn">bind_text</span>(s1, ctx.<span class="text-sy-fn">next_node_id</span>());
								</span>
							</div>
							<div class={LINE_BASE} data-r="10" data-on={line.value === 9 ? 'true' : 'false'}>
								<span class={LINE_NO}>10</span>
								<span class={LINE_CODE}>
									{'  '}ctx.<span class="text-sy-fn">write_raw</span>(<span class="text-sy-str">b&quot;&lt;/button&gt;&quot;</span>);
								</span>
							</div>
							<div class={LINE_BASE} data-r="11" data-on={line.value === 9 ? 'true' : 'false'}>
								<span class={LINE_NO}>11</span>
								<span class={LINE_CODE}>{'}'}</span>
							</div>
						</div>
						<div id="compiler-panel-ir" role="tabpanel" data-mode="ir" hidden={mode.value !== 'ir'}>
							<div class={LINE_BASE} data-r="1">
								<span class={LINE_NO}>1</span>
								<span class={LINE_CODE}>
									<span class="italic text-sy-cm">{'// Language-agnostic SSR-IR passed to any ViewPlugin'}</span>
								</span>
							</div>
							<div class={LINE_BASE} data-r="2" data-on={line.value === 3 ? 'true' : 'false'}>
								<span class={LINE_NO}>2</span>
								<span class={LINE_CODE}>
									{'{ '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;component&quot;</span>, <span class="text-sy-attr">&quot;name&quot;</span>:{' '}
									<span class="text-sy-str">&quot;Counter&quot;</span>, <span class="text-sy-attr">&quot;ops&quot;</span>: [
								</span>
							</div>
							<div class={LINE_BASE} data-r="3" data-on={line.value === 4 ? 'true' : 'false'}>
								<span class={LINE_NO}>3</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;alloc_signal&quot;</span>, <span class="text-sy-attr">&quot;id&quot;</span>:{' '}
									<span class="font-medium text-sy-num">0</span>, <span class="text-sy-attr">&quot;type&quot;</span>: <span class="text-sy-str">&quot;f64&quot;</span>,{' '}
									<span class="text-sy-attr">&quot;init&quot;</span>: <span class="font-medium text-sy-num">0</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="4" data-on={line.value === 5 ? 'true' : 'false'}>
								<span class={LINE_NO}>4</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;computed&quot;</span>, <span class="text-sy-attr">&quot;id&quot;</span>:{' '}
									<span class="font-medium text-sy-num">1</span>, <span class="text-sy-attr">&quot;sym&quot;</span>: <span class="text-sy-str">&quot;counter#c0&quot;</span>,{' '}
									<span class="text-sy-attr">&quot;deps&quot;</span>: [<span class="font-medium text-sy-num">0</span>]{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="5" data-on={line.value === 7 ? 'true' : 'false'}>
								<span class={LINE_NO}>5</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;open_tag&quot;</span>, <span class="text-sy-attr">&quot;tag&quot;</span>:{' '}
									<span class="text-sy-str">&quot;button&quot;</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="6" data-on={line.value === 7 ? 'true' : 'false'}>
								<span class={LINE_NO}>6</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;bind_handler&quot;</span>, <span class="text-sy-attr">&quot;ev&quot;</span>:{' '}
									<span class="text-sy-str">&quot;click&quot;</span>, <span class="text-sy-attr">&quot;chunk&quot;</span>: <span class="text-sy-str">&quot;counter#h0&quot;</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="7" data-on={line.value === 8 ? 'true' : 'false'}>
								<span class={LINE_NO}>7</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;bind_text&quot;</span>, <span class="text-sy-attr">&quot;signal&quot;</span>:{' '}
									<span class="font-medium text-sy-num">0</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="8" data-on={line.value === 8 ? 'true' : 'false'}>
								<span class={LINE_NO}>8</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;write_raw&quot;</span>, <span class="text-sy-attr">&quot;text&quot;</span>:{' '}
									<span class="text-sy-str">&quot; / &quot;</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="9" data-on={line.value === 8 ? 'true' : 'false'}>
								<span class={LINE_NO}>9</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;bind_text&quot;</span>, <span class="text-sy-attr">&quot;signal&quot;</span>:{' '}
									<span class="font-medium text-sy-num">1</span>
									{' },'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="10" data-on={line.value === 9 ? 'true' : 'false'}>
								<span class={LINE_NO}>10</span>
								<span class={LINE_CODE}>
									{'  { '}
									<span class="text-sy-attr">&quot;op&quot;</span>: <span class="text-sy-str">&quot;close_tag&quot;</span>, <span class="text-sy-attr">&quot;tag&quot;</span>:{' '}
									<span class="text-sy-str">&quot;button&quot;</span>
									{' }'}
								</span>
							</div>
							<div class={LINE_BASE} data-r="11">
								<span class={LINE_NO}>11</span>
								<span class={LINE_CODE}>{']}'}</span>
							</div>
						</div>
					</div>
				</div>
			</div>

			<div class="flex flex-wrap items-baseline gap-3 border border-t-0 border-ink bg-th px-3.5 py-2.5 text-sm">
				<strong class="font-mono text-xs font-semibold whitespace-nowrap text-accent">{noteKey}</strong>
				<span class="text-body">{noteText}</span>
			</div>

			<div class="mt-4 grid grid-cols-1 gap-3.5 md:grid-cols-2">
				<div class="border border-ink bg-paper p-3.5">
					<strong class="mb-1 block text-xs font-semibold uppercase tracking-[0.05em] text-ink">
						ViewPlugin <span class="ml-1.5 font-mono text-[0.7rem] font-medium normal-case text-accent">code generation</span>
					</strong>
					<p class="m-0 text-sm leading-relaxed text-dim">
						Reads <code class="bg-th px-1 text-xs">SSR-IR</code> JSON on stdin and emits native streaming view code plus KBP state encoding. Ships with Rust (
						<code class="bg-th px-1 text-xs">kelvac-view-rs</code>); implement the same contract for Go, Zig, C++, or any compiled language.
					</p>
				</div>
				<div class="border border-ink bg-paper p-3.5">
					<strong class="mb-1 block text-xs font-semibold uppercase tracking-[0.05em] text-ink">
						TransportPlugin <span class="ml-1.5 font-mono text-[0.7rem] font-medium normal-case text-accent">HTTP &amp; routing</span>
					</strong>
					<p class="m-0 text-sm leading-relaxed text-dim">
						Wires generated routes, streaming responses (<code class="bg-th px-1 text-xs">x-kelva-stream</code>), and <code class="bg-th px-1 text-xs">KVRQ</code> binary RPC into
						your server stack. Ships with Hyper (<code class="bg-th px-1 text-xs">kelvac-transport-rs-hyper</code>); swap in Axum, Actix, Go{' '}
						<code class="bg-th px-1 text-xs">net/http</code>, or custom servers.
					</p>
				</div>
			</div>
		</Sheet>
	);
};

export default CompilerSheet;
