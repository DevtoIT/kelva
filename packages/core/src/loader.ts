import type { KelvaStreamChunk } from './ssr/stream';

export interface KbpFrameView {
	readonly buf: ArrayBuffer;
	readonly dv: DataView;
	readonly bytes: Uint8Array;
	readonly wireVersion: number;
	readonly flags: number;
	readonly buildHash: number;
	readonly frameId: number;
	readonly scopeOff: number;
	readonly signalOff: number;
	readonly computedOff: number;
	readonly bindingOff: number;
	readonly textRunOff: number;
	readonly strPoolOff: number;
	readonly handleOff: number;
	readonly totalLen: number;
}

export interface KbpComponentScopeView {
	readonly kind: 'component';
	readonly frame: KbpFrameView;
	readonly scopeId: number;
	readonly parentScopeId: number | null;
	readonly sigIds: readonly number[];
}

export interface KbpLexicalScopeView {
	readonly kind: 'lexical';
	readonly frame: KbpFrameView;
	readonly scopeId: number;
	readonly parentScopeId: number | null;
	readSlot(index: number): unknown;
}

export type KbpScopeView = KbpComponentScopeView | KbpLexicalScopeView;

export interface HandlerContext {
	readonly el: Element;
	readonly currentTarget: Element;
	readonly scopeId: number;
	readonly mountNodeId: number;
	readonly runtime: KelvaRuntime;
	readonly scopes: Map<number, unknown>;
	readonly scope: unknown;
	readSignal<T = unknown>(sigId: number): T;
	writeSignal(sigId: number, value: unknown): void;
	readScope(scopeId: number): KbpScopeView | null;
}

export type StructuralBlockHandler = (anchorNodeId: number, blockSym: string, value: unknown, frame: KbpFrameView, sigId?: number) => void;
export type ExtendedSlotDecoder = (frame: KbpFrameView, slotOff: number) => unknown;
export type SoftNavListener = (retiredFrames: readonly KbpFrameView[]) => void;

export interface KelvaRuntime {
	scopes: Map<number, unknown>;
	readonly frames: Map<number, KbpFrameView>;
	readonly cowSignals: Map<number, unknown>;
	buildHash: number;
	chunkBase: string;
	softNavCount: number;
	registerEvents(csv: string | null | undefined): void;
	registerSymbol(sym: string, value: unknown): void;
	resolveSymbol(sym: string): Promise<unknown>;
	readSignal<T = unknown>(sigId: number): T;
	writeSignal(sigId: number, nextVal: unknown): void;
	readScope(scopeId: number): KbpScopeView | null;
	pushFrame(input: string | ArrayBuffer | Uint8Array, frameId?: number): KbpFrameView | null;
	swapAsyncSlot(slotId: number, content: HTMLTemplateElement | DocumentFragment | string): Element | null;
	activateMounts(root?: ParentNode): void;
	disposeMountsIn(root: ParentNode, includeRoot?: boolean): void;
	resetForSoftNav(shellFrame?: ArrayBuffer | Uint8Array): KbpFrameView | null;
	resetFramesFrom?(minFrameId: number): void;
	onStructuralBlock(handler: StructuralBlockHandler): void;
	onDecodeSlot(decoder: ExtendedSlotDecoder): void;
	onSoftNav(listener: SoftNavListener): () => void;
	onSignalChange?(sigId: number, listener: () => void): () => void;
	decodeB85(input: string): ArrayBuffer;
	/** @internal */
	_rf: Map<number, string | ArrayBuffer | Uint8Array>;
	/** @internal */
	_pf?: (input: string | ArrayBuffer | Uint8Array, frameId?: number) => KbpFrameView;
	/** @internal */
	_evict?: (minFrameId: number) => void;
	/** @internal */
	_mt?: (el: Element, trigger: string, run: () => void) => void;
	/** @internal */
	_pt?: Array<[Element, string, () => void]>;
	/** @internal */
	_is?: (el: Element) => void;
	/** @internal */
	_pi?: Element[];
	/** @internal */
	_tt?: (html: string) => string;
	/** @internal */
	_tj?: (script: string) => string;
	/** @internal */
	_tu?: (url: string) => string;
	/** @internal */
	_tr?: Record<number, () => void>;
	/** @internal */
	_d?: Record<number, [Promise<void>, () => void, number?]>;
	/** @internal */
	_y?: Record<string, unknown>;
	/** @internal */
	_e?: ExtendedSlotDecoder;
	/** @internal */
	_b?: StructuralBlockHandler;
	/** @internal */
	_w?: (id: number) => void;
	/** @internal */
	_ts?: (sigId: number, read: () => unknown, subscribe?: (listener: () => void) => () => void, owner?: object) => void;
	/** @internal */
	_nav?: (url: string) => void | Promise<void>;
	/** @internal */
	_refreshNav?: () => void | Promise<void>;
	/** @internal */
	_applyRevalidatedStream?: (headers: Headers) => { onChunk(chunk: KelvaStreamChunk): void | Promise<void>; finish(): Promise<void> } | null;
	/** @internal */
	_invalidateStreamCache?: () => void;
}

interface KelvaEl extends Element {
	_s?: 0 | 1 | 2;
	_c?: (() => void)[] | (() => void) | undefined;
	_q?: Promise<unknown>;
}

const g = window as unknown as { __KELVA__?: KelvaRuntime; __KELVA_KBP__?: (rt?: KelvaRuntime) => unknown; __KELVA_EXT__?: (rt?: KelvaRuntime) => unknown };
const ex = g.__KELVA__;
let rt: KelvaRuntime;

if (ex?.pushFrame) {
	rt = ex;
} else {
	const D = document;
	const L = 1 as unknown as boolean;
	const SEL = '[data-kv-mount],[data-kv-replace],[data-kv-delta],#__KBP__,[data-kv-island]';
	const ga = (e: Element | null, k: string) => e?.getAttribute?.(`data-kv-${k}`);
	const ld = () => D.readyState > 'k';

	const scopes: Map<number, unknown> = ex?.scopes || new Map();
	const frames = new Map<number, KbpFrameView>();
	const rawFrames = new Map<number, string | ArrayBuffer | Uint8Array>();
	const cow = new Map<number, unknown>();
	const syms: Record<string, unknown> = {};
	const chunks: Record<string, Promise<Record<string, unknown>> | undefined> = {};
	const mDef: Record<number, [Promise<void>, () => void, number?]> = {};
	const mTrig: Record<number, () => void> = {};
	const evs: Record<string, number> = {};
	let loadNav: (() => void) | undefined;

	const gm = (id: number) => {
		let r!: () => void;
		// biome-ignore lint/suspicious/noAssignInExpressions: loader size budget
		return (mDef[id] ||= [
			new Promise<void>((x) => {
				r = x;
			}),
			r,
		]) as [Promise<void>, () => void, number?];
	};

	const mkCtx = (el: Element, scopeId: number, mountNodeId: number): HandlerContext =>
		({ __proto__: rt, el, currentTarget: el, scopeId, mountNodeId, scope: scopes.get(mountNodeId) }) as unknown as HandlerContext;

	const res = async (k: string): Promise<unknown> => {
		if (!(k in syms)) {
			const [c, e] = k.split('#') as [string, string | undefined];
			if (!c || /[^\w/-]|^\//.test(c)) throw Error();
			const u = `${rt.chunkBase}${c}.js${rt.buildHash && !/(?:(?:^|\/)chunk-|\.)(?=[\w-]*\d)[\w-]{6,}$/.test(c) ? `?v=${rt.buildHash}` : ''}`;
			try {
				// biome-ignore lint/suspicious/noAssignInExpressions: loader size budget
				syms[k] = (await (chunks[u] ||= import(/* @vite-ignore */ u) as Promise<Record<string, unknown>>))[e || 'default'];
			} catch (x) {
				delete chunks[u];
				throw x;
			}
		}
		return syms[k];
	};

	const regEv = (csv?: string | null): void => {
		if (csv) {
			for (const t of csv.split(',')) {
				if (t && !evs[t]) {
					evs[t] = 1;
					D.addEventListener(t, onEv, L);
				}
			}
		}
	};

	const runMount = (e: KelvaEl, mId: number, symStr: string, sid: number): void => {
		if (e._s === 2 || !e.isConnected) return;
		e._s = 2;
		delete mTrig[mId];
		const d = gm(mId);
		void (async () => {
			try {
				const fns = await Promise.all(symStr.split(',').map(res));
				if (e.isConnected) {
					const ctx = mkCtx(e, sid, mId);
					for (const fn of fns) {
						try {
							const c = (fn as ((el: Element, c: HandlerContext) => (() => void) | undefined) | undefined)?.(e, ctx);
							// biome-ignore lint/suspicious/noAssignInExpressions: loader size budget
							if (typeof c === 'function') ((e._c ||= []) as (() => void)[]).push(c);
						} catch (x) {
							console.error(x);
						}
					}
				}
			} catch (x) {
				console.error(x);
			}
			d[2] = 1;
			d[1]();
		})();
	};

	const pf = (input: string | ArrayBuffer | Uint8Array, fid?: number): KbpFrameView | null => {
		if (rt._pf) {
			const f = rt._pf(input, fid);
			scan();
			return f;
		}
		let id = fid;
		if (id == null) {
			if (typeof input === 'string') return null;
			const b = (input as Uint8Array).buffer ? (input as Uint8Array) : new Uint8Array(input as ArrayBuffer);
			id = (b[12] as number) | ((b[13] as number) << 8);
		}
		rawFrames.set(id, input);
		scan();
		return null;
	};

	let tp: { createHTML(s: string): string; createScript(s: string): string; createScriptURL(s: string): string } | undefined;
	if (!ex?._tt || !ex._tj || !ex._tu) {
		try {
			tp = (
				g as unknown as {
					trustedTypes?: {
						createPolicy(
							name: string,
							rules: { createHTML(s: string): string; createScript(s: string): string; createScriptURL(s: string): string },
						): { createHTML(s: string): string; createScript(s: string): string; createScriptURL(s: string): string };
					};
				}
			).trustedTypes?.createPolicy('kelva', { createHTML: (s) => s, createScript: (s) => s, createScriptURL: (s) => s });
		} catch {}
	}
	const tt = ex?._tt || ((s: string): string => (tp ? tp.createHTML(s) : s));
	const tj = ex?._tj || ((s: string): string => (tp ? tp.createScript(s) : s));
	const tu = ex?._tu || ((s: string): string => (tp ? tp.createScriptURL(s) : s));

	const sw = (id: number, c: HTMLTemplateElement | DocumentFragment | string): Element | null => {
		const s = D.querySelector(`[data-kv-slot="${+id}"]`);
		if (s) {
			if (typeof c === 'string') {
				s.innerHTML = tt(c);
			} else {
				const t = (c as HTMLTemplateElement).content;
				s.replaceChildren(t || c);
				if (t) (c as Element).remove();
			}
			scan(s);
		}
		return s;
	};

	const scan = (r?: ParentNode | unknown): void => {
		const p = (r as ParentNode | undefined)?.querySelectorAll ? (r as ParentNode) : D;
		const q = p.querySelectorAll(SEL);
		let added = 0;
		for (const e of ((p as Element).matches?.(SEL) ? [p, ...q] : q) as Iterable<KelvaEl>) {
			if (e._s) continue;
			const rep = ga(e, 'replace');
			if (rep != null) {
				if (sw(+rep, e as HTMLTemplateElement)) {
					e._s = 1;
					regEv(ga(e, 'ev'));
					added = 1;
				}
				continue;
			}
			const dlt = ga(e, 'delta');
			if (dlt != null || e.id === '__KBP__') {
				if (e.nextSibling || !ld()) {
					e._s = 1;
					const t = (e.textContent || '').trim();
					if (t) {
						const fid = +(dlt || 0);
						if (rt._pf) rt._pf(t, fid);
						else rawFrames.set(fid, t);
						added = 1;
					}
				}
				continue;
			}
			const mnt = ga(e, 'mount');
			if (mnt) {
				const [mStr, symStr, sStr, ...rest] = mnt.split(':') as [string, string, string, ...string[]];
				const mId = +mStr;
				const sid = +sStr;
				const trig = rest.join(':');
				const fid = sid >>> 16;
				if (frames.has(fid) || rawFrames.has(fid) || (!fid && !ld())) {
					e._s = 1;
					const go = () => runMount(e, mId, symStr, sid);
					if (!trig) go();
					else {
						mTrig[mId] = go;
						if (trig !== 'e') {
							if (rt._mt) rt._mt(e, trig, go);
							// biome-ignore lint/suspicious/noAssignInExpressions: loader size budget
							else (rt._pt ||= []).push([e, trig, go]);
						}
					}
				}
				continue;
			}
			const isl = ga(e, 'island');
			if (isl) {
				const sid = +(isl.split(':')[1] || 0);
				const fid = sid >>> 16;
				if (sid < 0 || frames.has(fid) || rawFrames.has(fid) || (!fid && !ld())) {
					e._s = 1;
					if (rt._is) rt._is(e);
					// biome-ignore lint/suspicious/noAssignInExpressions: loader size budget
					else (rt._pi ||= []).push(e);
				}
			}
		}
		if (added) scan();
		if (rt._pi?.length || rt._pt?.some(([, t]) => t !== 'i' && t !== 'idle' && t !== 'v' && t !== 'visible')) loadNav?.();
	};

	const setQ = (el: KelvaEl, p: Promise<unknown>): void => {
		const w: Promise<unknown> = p.catch(console.error).finally(() => {
			if (el._q === w) el._q = undefined;
		});
		el._q = w;
	};

	const onEv = (ev: Event): void => {
		for (let el = ev.target as KelvaEl | null; el && !ev.cancelBubble; el = (ev.bubbles && el.parentElement) as KelvaEl | null) {
			const raw = ga(el, ev.type);
			if (raw) {
				const [sym, s, m, fl] = raw.split('|') as [string, string | undefined, string | undefined, string | undefined];
				const f = +(fl || 0);
				if (f & 4 && ev.target !== el) continue;
				if (f & 1) ev.preventDefault();
				const mid = m ? +m : -1;
				const sid = +(s || -1);
				if (sym in syms && !el._q && (mid < 0 || (!(mid in mTrig) && Boolean(mDef[mid]?.[2])))) {
					try {
						const r = (syms[sym] as ((e: Event, c: HandlerContext) => unknown) | undefined)?.(ev, mkCtx(el, sid, mid));
						if ((r as { then?: unknown } | null | undefined)?.then) setQ(el, Promise.resolve(r));
					} catch (x) {
						console.error(x);
					}
				} else {
					if (mid >= 0) mTrig[mid]?.();
					const sp = res(sym);
					const q = el._q;
					setQ(
						el,
						(async () => {
							await q;
							if (mid >= 0) await gm(mid)[0];
							return ((await sp) as ((e: Event, c: HandlerContext) => unknown) | undefined)?.(ev, mkCtx(el, sid, mid));
						})(),
					);
				}
				if (f & 2) break;
			}
		}
	};

	const bs = D.querySelector('[data-kv-base]');
	rt = {
		scopes,
		frames,
		cowSignals: cow,
		buildHash: +(ga(bs, 'hash') || 0),
		chunkBase: ex?.chunkBase || ga(bs, 'base') || '/_kv/',
		_rf: rawFrames,
		_d: mDef,
		_tr: mTrig,
		_y: syms,
		_tt: tt,
		_tj: tj,
		_tu: tu,
		registerEvents: regEv,
		resolveSymbol: res,
		pushFrame: pf,
		swapAsyncSlot: sw,
		activateMounts: scan,
	} as unknown as KelvaRuntime;

	(rt as unknown as { runtime: KelvaRuntime }).runtime = rt;
	regEv(ga(bs, 'ev'));
	g.__KELVA__ = rt;
	g.__KELVA_KBP__?.(rt);
	g.__KELVA_EXT__?.(rt);

	const nav = ga(bs, 'nav');
	if (nav) {
		let nl = 0;
		const navEvs = ['pointerover', 'focusin', 'touchstart'] as const;
		const ln = (): void => {
			if (!nl) {
				nl = 1;
				for (const t of navEvs) D.removeEventListener(t, onNav);
				removeEventListener('popstate', ln);
				removeEventListener('load', sched);
				void import(/* @vite-ignore */ nav).catch(console.error);
			}
		};
		loadNav = ln;
		const onNav = (ev: Event): void => {
			const t = ev.target as Node | null;
			if (((t as Element | null)?.closest ? (t as Element) : t?.parentElement)?.closest('a[data-kv-link]')) ln();
		};
		const sched = (): void => {
			const ric = (window as unknown as { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => void }).requestIdleCallback;
			if (ric) ric(ln, { timeout: 2000 });
			else setTimeout(ln, 250);
		};
		for (const t of navEvs) D.addEventListener(t, onNav, { passive: L });
		addEventListener('popstate', ln);
		if (D.readyState === 'complete') sched();
		else addEventListener('load', sched, { once: L });
	}

	scan();
	if (ld()) {
		let q = 0;
		const done = (): void => {
			if (!ld()) {
				mo.disconnect();
				D.removeEventListener('readystatechange', done);
				scan();
			}
		};
		const mo = new MutationObserver(() => {
			if (!q) {
				q = 1;
				queueMicrotask(() => {
					q = 0;
					ld() ? scan() : done();
				});
			}
		});
		mo.observe(D, { childList: L, subtree: L });
		D.addEventListener('readystatechange', done);
	}
}

export const runtime: KelvaRuntime = rt;
