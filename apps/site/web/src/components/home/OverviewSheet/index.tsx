import type { Component } from '@kelva/core';

import { QuickstartBox } from '~/components/QuickstartBox';
import { Sheet } from '~/components/Sheet';

import '~/diagrams.css';

const FOLDER_LINK_CLASS =
	'flex flex-col items-center justify-center gap-0.5 border-b border-r border-ink px-1.5 py-2.5 text-center text-xs font-semibold uppercase tracking-[0.07em] text-ink no-underline transition hover:bg-ink hover:text-paper md:border-b-0 md:last:border-r-0';

const BULLET_ITEM_CLASS = 'relative mb-1.5 pl-3.5 text-[0.9375rem] leading-snug text-body before:absolute before:left-0 before:top-[0.58em] before:size-[5px] before:bg-accent';

export const OverviewSheet: Component = () => (
	<Sheet id="overview" ariaLabel="Overview" headerLeft="Kelva · Technical Overview" headerRight="Polyglot SSR & Resumable UI" footerLeft="Kelva" footerRight="Page 1 · Overview">
		<nav aria-label="Sections on this page" class="mb-6 grid grid-cols-2 border border-ink sm:grid-cols-3 md:grid-cols-5">
			<a href="#lifecycle" class={FOLDER_LINK_CLASS}>
				01 Lifecycle
				<span class="font-mono text-[0.6875rem] font-normal tracking-normal normal-case opacity-75">download early, run late</span>
			</a>
			<a href="#compiler" class={FOLDER_LINK_CLASS}>
				02 Compiler
				<span class="font-mono text-[0.6875rem] font-normal tracking-normal normal-case opacity-75">TSX to any backend</span>
			</a>
			<a href="#layers" class={FOLDER_LINK_CLASS}>
				03 Layers
				<span class="font-mono text-[0.6875rem] font-normal tracking-normal normal-case opacity-75">L0 · L1 · L2</span>
			</a>
			<a href="#performance" class={FOLDER_LINK_CLASS}>
				04 Performance
				<span class="font-mono text-[0.6875rem] font-normal tracking-normal normal-case opacity-75">100 × 4 · Web Vitals</span>
			</a>
			<a href="#inspect" class={`${FOLDER_LINK_CLASS} col-span-2 border-r-0 border-b-0 sm:col-span-1`}>
				05 Inspect
				<span class="font-mono text-[0.6875rem] font-normal tracking-normal normal-case opacity-75">kelvac inspect</span>
			</a>
		</nav>

		<div class="border-b-2 border-ink pt-1.5 pb-5">
			<div class="mb-2.5 font-mono text-xs font-medium text-dim">
				<strong class="font-semibold text-accent">Resumable Web UI</strong> + <strong class="font-semibold text-accent">Polyglot SSR Compiler</strong>
			</div>
			<h1 class="m-0 max-w-[16em] text-[clamp(2rem,4.6vw,3.4rem)] leading-[1.05] font-bold tracking-[-0.03em] text-ink">
				Components that do not run until someone <em class="not-italic text-accent">uses</em> them.
			</h1>
			<div class="mt-5 grid grid-cols-1 items-end gap-x-9 gap-y-4.5 lg:grid-cols-[minmax(0,1fr)_minmax(0,480px)]">
				<p class="m-0 text-[1.0625rem] leading-relaxed text-body">
					Write TypeScript and TSX. <code class="bg-th px-1 py-0.5 text-[0.85em]">kelvac</code> compiles views into a language-agnostic streaming IR, and plugins generate native
					server code for Rust, Go, Zig, C++, or any framework. Zero hydration on page load.
				</p>
				<div class="min-w-0">
					<div class="mb-1.5 flex justify-between text-xs font-semibold uppercase tracking-[0.09em] text-dim">
						<span>Quickstart</span>
						<span>create-kelva</span>
					</div>
					<QuickstartBox />
				</div>
			</div>
		</div>

		<div class="grid grid-cols-1 pt-5 lg:grid-cols-3">
			<div class="pb-4 lg:pr-5.5 lg:pb-0">
				<h2 class="mb-2 text-base font-semibold uppercase tracking-[0.04em] text-ink">Resumable runtime</h2>
				<ul class="m-0 list-none p-0">
					<li class={BULLET_ITEM_CLASS}>Zero hydration: no component code runs on page load</li>
					<li class={BULLET_ITEM_CLASS}>
						Fine-grained <code class="bg-th px-1 text-[0.82em]">signal</code>, <code class="bg-th px-1 text-[0.82em]">computed</code>, and{' '}
						<code class="bg-th px-1 text-[0.82em]">store</code>
					</li>
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">lazy$()</code> handlers prefetched in a Web Worker and cached before you click
					</li>
				</ul>
			</div>
			<div class="border-t border-rule pt-4 pb-4 lg:border-t-0 lg:border-l lg:px-5.5 lg:py-0">
				<h2 class="mb-2 text-base font-semibold uppercase tracking-[0.04em] text-ink">Polyglot plugin compiler</h2>
				<ul class="m-0 list-none p-0">
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">kelvac</code> lowers TSX and MDX to a streaming <code class="bg-th px-1 text-[0.82em]">SSR-IR</code>
					</li>
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">ViewPlugin</code> emits server code in any language (Rust, Go, Zig, C++, or custom)
					</li>
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">TransportPlugin</code> wires routes into any HTTP framework (Hyper, Axum, net/http, or custom)
					</li>
				</ul>
			</div>
			<div class="border-t border-rule pt-4 lg:border-t-0 lg:border-l lg:pt-0 lg:pl-5.5">
				<h2 class="mb-2 text-base font-semibold uppercase tracking-[0.04em] text-ink">Binary contracts</h2>
				<ul class="m-0 list-none p-0">
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">KBP</code> 8-byte aligned state frames read directly via <code class="bg-th px-1 text-[0.82em]">DataView</code>
					</li>
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">KVRQ</code> binary RPC and server actions
					</li>
					<li class={BULLET_ITEM_CLASS}>
						<code class="bg-th px-1 text-[0.82em]">ServerHandle&lt;T&gt;</code> signed or encrypted tokens
					</li>
				</ul>
			</div>
		</div>

		<figure class="mt-6 overflow-x-auto border border-ink px-4 pt-4 pb-3">
			<svg
				class="draw min-w-[640px]"
				viewBox="0 0 1000 310"
				role="img"
				aria-label="Kelva architecture: TSX and MDX compile through kelvac into streaming SSR-IR, then ViewPlugin and TransportPlugin generate native server code in any language. The server streams HTML and KBP state to the browser while Vite emits lazy chunks cached by a worker and service worker.">
				<defs>
					<marker id="ar" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
						<path d="M0 0L10 5L0 10z" class="fk" />
					</marker>
					<marker id="ara" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
						<path d="M0 0L10 5L0 10z" class="fa" />
					</marker>
				</defs>
				<path class="box" d="M16 98H116L132 114V182H16Z" />
				<path class="ln" d="M116 98V114H132" />
				<text class="t1" x="74" y="138" text-anchor="middle">
					TSX / MDX
				</text>
				<text class="sub" x="74" y="156" text-anchor="middle">
					web/src/routes
				</text>
				<path class="ln" d="M132 140H176" marker-end="url(#ar)" />

				<rect class="dash" x="164" y="34" width="448" height="232" />
				<text class="t2" x="178" y="54">
					BUILD TIME · KELVAC + STDIO JSON PLUGINS
				</text>

				<rect class="box" x="180" y="96" width="112" height="86" />
				<text class="t1" x="236" y="128" text-anchor="middle">
					kelvac
				</text>
				<text class="sub" x="236" y="146" text-anchor="middle">
					compiler
				</text>
				<text class="sub" x="236" y="163" text-anchor="middle">
					SSR-IR
				</text>

				<path class="ln" d="M292 118H352" marker-end="url(#ar)" />
				<path class="ln" d="M292 162H352" marker-end="url(#ar)" />
				<text class="sub" x="322" y="110" text-anchor="middle">
					JSON
				</text>

				<rect class="boxa" x="356" y="76" width="236" height="58" />
				<text class="t1" x="474" y="100" text-anchor="middle">
					ViewPlugin (language)
				</text>
				<text class="sub" x="474" y="119" text-anchor="middle">
					Rust · Go · Zig · C++ · any
				</text>

				<rect class="box2" x="356" y="148" width="236" height="58" />
				<text class="t1" x="474" y="172" text-anchor="middle">
					TransportPlugin (HTTP)
				</text>
				<text class="sub" x="474" y="191" text-anchor="middle">
					Hyper · Axum · net/http · any
				</text>

				<path class="ln" d="M236 182V238H804V186H848" marker-end="url(#ar)" stroke-dasharray="5 3" />
				<rect class="bg" x="380" y="226" width="196" height="20" />
				<text class="sub" x="478" y="240" text-anchor="middle">
					/_kv/* lazy$() handler chunks
				</text>

				<path class="ln" d="M592 105H646" marker-end="url(#ar)" />
				<path class="ln" d="M592 177H646" marker-end="url(#ar)" />
				<rect class="box" x="650" y="84" width="124" height="114" />
				<text class="t1" x="712" y="122" text-anchor="middle">
					Native server
				</text>
				<text class="sub" x="712" y="142" text-anchor="middle">
					streaming HTML
				</text>
				<text class="sub" x="712" y="159" text-anchor="middle">
					KBP + KVRQ
				</text>
				<text class="sub" x="712" y="176" text-anchor="middle">
					your stack
				</text>

				<path class="lna" d="M774 114H848" marker-end="url(#ara)" />
				<text class="sub" x="811" y="105" text-anchor="middle">
					HTML + KBP
				</text>

				<rect class="box" x="852" y="54" width="132" height="212" stroke-width="1.8" />
				<text class="t2" x="918" y="76" text-anchor="middle">
					BROWSER
				</text>
				<rect class="box2" x="864" y="90" width="108" height="46" />
				<text class="t1" x="918" y="110" text-anchor="middle">
					loader.js
				</text>
				<text class="sub" x="918" y="126" text-anchor="middle">
					0 B app JS run
				</text>
				<rect class="box2" x="864" y="154" width="108" height="44" />
				<text class="t1" x="918" y="173" text-anchor="middle">
					Worker
				</text>
				<text class="sub" x="918" y="189" text-anchor="middle">
					prefetch chunks
				</text>
				<rect class="box2" x="864" y="212" width="108" height="42" />
				<text class="t1" x="918" y="230" text-anchor="middle">
					SW cache
				</text>
				<text class="sub" x="918" y="245" text-anchor="middle">
					0 ms on click
				</text>
				<path class="ln" d="M918 136V152" marker-end="url(#ar)" />
				<path class="ln" d="M918 198V210" marker-end="url(#ar)" />

				<path class="hair" d="M164 274V298M612 274V298M650 274V298M984 274V298" />
				<path class="hair" d="M168 290H608M654 290H980" marker-start="url(#ar)" marker-end="url(#ar)" />
				<rect class="bg" x="336" y="282" width="104" height="16" />
				<text class="t2" x="388" y="294" text-anchor="middle">
					BUILD TIME
				</text>
				<rect class="bg" x="760" y="282" width="114" height="16" />
				<text class="t2" x="817" y="294" text-anchor="middle">
					REQUEST TIME
				</text>
			</svg>
			<figcaption class="mt-2.5 text-center text-xs font-semibold uppercase tracking-[0.04em] text-dim">Fig 1. Polyglot compilation and resumable delivery</figcaption>
		</figure>
	</Sheet>
);

export default OverviewSheet;
