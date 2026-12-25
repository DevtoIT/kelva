import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';

import { SectionHeading } from '~/components/SectionHeading';
import { Sheet } from '~/components/Sheet';

const LAYER_BTN_CLASS =
	'flex w-full cursor-pointer items-center justify-between gap-4 border-[1.5px] border-ink bg-paper px-4.5 py-4 text-left transition-opacity hover:bg-th data-[state=on]:border-2 data-[state=on]:border-accent data-[state=on]:bg-accent-tint data-[state=off]:opacity-45';

export const LayersSheet: Component = () => {
	const selected = signal(2);

	return (
		<Sheet
			id="layers"
			ariaLabel="Three layers"
			headerLeft="Kelva · Architecture"
			headerRight="Incremental adoption"
			footerLeft="Kelva"
			footerRight="Page 4 · Three layers"
			contentAuto>
			<SectionHeading number="03">Three layers: adopt only what you need</SectionHeading>
			<p class="mb-4 text-base leading-relaxed text-body">
				Kelva is split into three independent layers. Use Layer 0 for client reactivity on any existing site, add Layer 1 for SPA routing, or compile to a native backend with Layer
				2.
			</p>

			<div class="mt-4 grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1.05fr)_minmax(0,0.95fr)]">
				<figure class="m-0 border border-ink bg-paper p-4">
					<div class="flex flex-col">
						<button
							type="button"
							class={LAYER_BTN_CLASS}
							data-state={selected.value >= 2 ? 'on' : 'off'}
							aria-pressed={selected.value === 2 ? 'true' : 'false'}
							onClick$={lazy$(() => {
								selected.value = 2;
							})}>
							<div>
								<div class="text-[0.7rem] font-semibold uppercase tracking-[0.08em] text-ink">Layer 2 · Polyglot SSR</div>
								<div class="mt-1 text-sm font-semibold text-ink">kelvac + ViewPlugin + TransportPlugin</div>
							</div>
							<div class="text-right font-mono text-[0.6875rem] leading-relaxed text-dim">
								<div>native binary</div>
								<div>KBP + KVRQ</div>
							</div>
						</button>

						<div aria-hidden="true" class="mx-auto h-5.5 w-[1.5px] bg-ink" />

						<button
							type="button"
							class={LAYER_BTN_CLASS}
							data-state={selected.value >= 1 ? 'on' : 'off'}
							aria-pressed={selected.value === 1 ? 'true' : 'false'}
							onClick$={lazy$(() => {
								selected.value = 1;
							})}>
							<div>
								<div class="text-[0.7rem] font-semibold uppercase tracking-[0.08em] text-ink">Layer 1 · Routing &amp; Layouts</div>
								<div class="mt-1 text-sm font-semibold text-ink">@kelva/router + @kelva/vite</div>
							</div>
							<div class="text-right font-mono text-[0.6875rem] leading-relaxed text-dim">
								<div>SPA / soft nav</div>
								<div>prefetch links</div>
							</div>
						</button>

						<div aria-hidden="true" class="mx-auto h-5.5 w-[1.5px] bg-ink" />

						<button
							type="button"
							class={LAYER_BTN_CLASS}
							data-state="on"
							aria-pressed={selected.value === 0 ? 'true' : 'false'}
							onClick$={lazy$(() => {
								selected.value = 0;
							})}>
							<div>
								<div class="text-[0.7rem] font-semibold uppercase tracking-[0.08em] text-ink">Layer 0 · Resumable Core</div>
								<div class="mt-1 text-sm font-semibold text-ink">@kelva/core + @kelva/vite</div>
							</div>
							<div class="text-right font-mono text-[0.6875rem] leading-relaxed text-dim">
								<div>MPA / islands</div>
								<div>signals + lazy$()</div>
							</div>
						</button>
					</div>
					<figcaption class="mt-3 text-center text-xs font-semibold uppercase tracking-[0.04em] text-dim">Click any layer to see what it includes</figcaption>
				</figure>

				<div class="border-[1.5px] border-ink" aria-live="polite">
					<div class="flex justify-between gap-2 bg-ink px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.07em] text-paper">
						<span>{selected.value === 0 ? 'Layer 0 · Resumable Core (MPA)' : selected.value === 1 ? 'Layer 1 · File-System Router (SPA)' : 'Layer 2 · Polyglot SSR'}</span>
						<span class="font-mono font-normal opacity-80">{selected.value === 0 ? 'L0 only' : selected.value === 1 ? 'L0 + L1' : 'L0 + L1 + L2'}</span>
					</div>
					<div class="p-3.5">
						<p class="mb-3 text-sm leading-relaxed text-body">
							{selected.value === 0
								? 'Drop fine-grained signals and lazy$() event chunking onto any static HTML or server-rendered site with zero hydration.'
								: selected.value === 1
									? 'Adds file-system routes, nested layouts, <Slot />, active links, and hover route prefetching on top of Layer 0.'
									: 'Compiles TSX and MDX into streaming SSR-IR and generates native server code via View and Transport plugins. Streams HTML + KBP frames with zero hydration.'}
						</p>
						<dl class="m-0 grid grid-cols-[115px_minmax(0,1fr)] gap-x-3 gap-y-2 border-t border-rule pt-2.5 text-sm">
							<dt class="text-[0.7rem] font-semibold uppercase tracking-[0.06em] text-dim">Packages</dt>
							<dd class="m-0 font-mono text-xs text-ink">
								{selected.value === 0
									? '@kelva/core, @kelva/vite'
									: selected.value === 1
										? '@kelva/core, @kelva/router, @kelva/vite'
										: '@kelva/core, @kelva/router, @kelva/vite, kelvac'}
							</dd>

							<dt class="text-[0.7rem] font-semibold uppercase tracking-[0.06em] text-dim">Server</dt>
							<dd class="m-0 text-ink">
								{selected.value === 0
									? 'Any existing server or static host (no Kelva backend required)'
									: selected.value === 1
										? 'Any static host or HTTP API'
										: 'Native backend via stdio JSON plugins (Rust + Hyper, or custom Go, Zig, C++ plugins)'}
							</dd>

							<dt class="text-[0.7rem] font-semibold uppercase tracking-[0.06em] text-dim">Browser</dt>
							<dd class="m-0 text-ink">
								{selected.value === 0
									? 'Signals, computed, store, compact loader, lazy$() chunks'
									: selected.value === 1
										? 'Client router + streaming soft navigation + prefetch'
										: 'Compact loader (~2 KB gz), Worker prefetcher, SW cache'}
							</dd>

							<dt class="text-[0.7rem] font-semibold uppercase tracking-[0.06em] text-dim">State wire</dt>
							<dd class="m-0 text-ink">
								{selected.value === 0 ? 'In-memory ScopeRegistry' : selected.value === 1 ? 'ScopeRegistry or KBP streams' : '8-byte aligned KBP frames + KVRQ binary RPC'}
							</dd>
						</dl>
					</div>
				</div>
			</div>
		</Sheet>
	);
};

export default LayersSheet;
