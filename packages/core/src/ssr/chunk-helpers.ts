import type { KbpComponentScopeView, KbpFrameView, KbpScopeView, KelvaRuntime } from '../loader';
import type { ReadonlySignal } from '../signal';
import type { ComputedTableEntry } from './runtime';

import { decodeB85 } from './b85';
import { ensureMountScope, resolveMountLocal, resolveRef } from './dom-helpers';
import { getKelvaRuntime, iterComputedEntries, parseKbpFrameView } from './runtime';

export { ensureMountScope, resolveMountLocal, resolveRef };

const SIGNAL_KEY = Symbol.for('kelva.signal');

export interface SignalProxy<T = unknown> extends ReadonlySignal<T> {
	value: T;
	peek(): T;
	subscribe(listener: (value: T) => void): () => void;
}

export interface ReadonlySignalProxy<T = unknown> extends ReadonlySignal<T> {
	readonly value: T;
	peek(): T;
	subscribe(listener: (value: T) => void): () => void;
}

export type SignalReader = <T = unknown>(sigId: number) => T;

export interface SignalIO {
	readSignal<T = unknown>(sigId: number): T;
	writeSignal(sigId: number, value: unknown): void;
}

const utf8 = new TextDecoder();
const MAX_COMPUTED_ITERATIONS = 10_000;

interface KelvaKbpGlobal {
	__KELVA_KBP__?: (rt?: KelvaRuntime) => KelvaRuntime | undefined;
}

export function ensureKbpRuntime(runtime?: KelvaRuntime): KelvaRuntime | undefined {
	const rt = runtime ?? getKelvaRuntime();
	if (rt === undefined) {
		(globalThis as KelvaKbpGlobal).__KELVA_KBP__ = ensureKbpRuntime;
		return undefined;
	}
	if (rt._pf !== undefined) {
		return rt;
	}

	const textRuns = new Map<number, Record<number, Text[]>>();
	const elCache = new Map<number, Map<number, Element>>();
	const depToComputed = new Map<number, Map<number, ComputedTableEntry[]>>();
	const watchers = new Map<number, Set<() => void>>();
	const pendingChanged = new Set<number>();
	const dirtyTargets = new Set<number>();
	let flushScheduled = false;
	let flushing = false;
	let structuralLoading: Promise<void> | null = null;

	const indexComputed = (frame: KbpFrameView): void => {
		const map = new Map<number, ComputedTableEntry[]>();
		iterComputedEntries(frame, (entry) => {
			if (entry.sym.length === 0) {
				return;
			}
			for (let i = 0; i < entry.deps.length; i += 1) {
				const depId = entry.deps[i] as number;
				let list = map.get(depId);
				if (list === undefined) {
					list = [];
					map.set(depId, list);
				}
				list.push(entry);
			}
		});
		if (map.size > 0) {
			depToComputed.set(frame.frameId, map);
		} else {
			depToComputed.delete(frame.frameId);
		}
	};

	const parseFrame = (input: string | ArrayBuffer | Uint8Array, expectedFrameId?: number): KbpFrameView => {
		const frame = parseKbpFrameView(typeof input === 'string' ? decodeB85(input) : input);
		rt.frames.set(frame.frameId, frame);
		rt._rf.delete(frame.frameId);
		if (expectedFrameId !== undefined && expectedFrameId !== frame.frameId) {
			rt._rf.delete(expectedFrameId);
		}
		if (frame.frameId === 0 && rt.buildHash === 0) {
			rt.buildHash = frame.buildHash;
		}
		textRuns.delete(frame.frameId);
		elCache.delete(frame.frameId);
		indexComputed(frame);
		return frame;
	};

	const ensureFrame = (frameId: number): KbpFrameView | undefined => {
		const existing = rt.frames.get(frameId);
		if (existing !== undefined) {
			if (!depToComputed.has(frameId) && existing.computedOff !== 0) {
				indexComputed(existing);
			}
			return existing;
		}
		const raw = rt._rf.get(frameId);
		if (raw === undefined) {
			return undefined;
		}
		return parseFrame(raw, frameId);
	};

	const ensureAllRawFrames = (): void => {
		if (rt._rf.size === 0) {
			return;
		}
		for (const [fid, raw] of Array.from(rt._rf.entries())) {
			parseFrame(raw, fid);
		}
	};

	const dec = (frame: KbpFrameView, offset: number): unknown => {
		const dv = frame.dv;
		const tag = frame.bytes[offset] as number;
		const subtype = frame.bytes[offset + 1] as number;
		const meta = dv.getUint16(offset + 2, true);
		const payload = dv.getUint32(offset + 4, true);
		if (tag < 4) {
			if (tag === 0) {
				return subtype === 0 ? null : undefined;
			}
			if (tag === 1) {
				return payload !== 0;
			}
			if (tag === 2) {
				return subtype === 0 ? payload | 0 : payload >>> 0;
			}
			return dv.getFloat64(payload, true);
		}
		if (tag === 6) {
			const start = frame.strPoolOff + payload;
			if (meta === 0xffff) {
				const len = dv.getUint32(start, true);
				return utf8.decode(frame.bytes.subarray(start + 4, start + 4 + len));
			}
			return utf8.decode(frame.bytes.subarray(start, start + meta));
		}
		if (rt._e === undefined) {
			throw new Error(`Kelva KBP extended slot decoder is not installed for tag 0x${tag.toString(16)}; call installKbpDecoder() before reading complex KBP slots`);
		}
		return rt._e(frame, offset);
	};

	const elOf = (frameId: number, nodeId: number): Element | null => {
		let fCache = elCache.get(frameId);
		if (fCache !== undefined) {
			const cached = fCache.get(nodeId);
			if (cached?.isConnected) {
				return cached;
			}
		}
		const b36 = nodeId.toString(36);
		const el = document.getElementById(`_kv${b36}`) ?? document.querySelector(`[data-kv="${b36}"]`);
		if (el !== null) {
			if (fCache === undefined) {
				fCache = new Map<number, Element>();
				elCache.set(frameId, fCache);
			}
			fCache.set(nodeId, el);
		}
		return el;
	};

	const triggerStructural = (tid: number, nm: string, v: unknown, frame: KbpFrameView, id: number): void => {
		if (rt._b !== undefined) {
			rt._b(tid, nm, v, frame, id);
			return;
		}
		if (structuralLoading === null) {
			structuralLoading = import('./structural')
				.then(({ installStructuralReconciler }) => {
					installStructuralReconciler(rt);
				})
				.catch((err: unknown) => {
					console.error('Kelva structural reconciler failed to load:', err);
				})
				.finally(() => {
					structuralLoading = null;
				});
		}
		void structuralLoading.then(() => {
			rt._b?.(tid, nm, v, frame, id);
		});
	};

	const markDependents = (changedId: number): void => {
		ensureAllRawFrames();
		for (const map of depToComputed.values()) {
			const entries = map.get(changedId);
			if (entries === undefined) {
				continue;
			}
			for (const entry of entries) {
				if (!dirtyTargets.has(entry.targetId)) {
					dirtyTargets.add(entry.targetId);
					markDependents(entry.targetId);
				}
			}
		}
	};

	const runComputedEntry = (entry: ComputedTableEntry, resolved: unknown): void => {
		if (typeof resolved !== 'function') {
			return;
		}
		dirtyTargets.delete(entry.targetId);
		const nextVal = (resolved as (r: SignalReader, d: Uint32Array, runtime: KelvaRuntime) => unknown)(readSignal, entry.deps, rt);
		if (!Object.is(readSignal(entry.targetId), nextVal)) {
			writeSignal(entry.targetId, nextVal);
		}
	};

	const flushPending = (): void => {
		flushScheduled = false;
		if (flushing) {
			return;
		}
		flushing = true;
		let iterations = 0;
		try {
			while (pendingChanged.size > 0) {
				iterations += 1;
				if (iterations > MAX_COMPUTED_ITERATIONS) {
					pendingChanged.clear();
					dirtyTargets.clear();
					throw new Error('Kelva computed propagation exceeded maximum iterations');
				}
				const batchIds = Array.from(pendingChanged);
				pendingChanged.clear();

				const toRun = new Map<number, ComputedTableEntry>();
				for (const changedId of batchIds) {
					for (const map of depToComputed.values()) {
						const entries = map.get(changedId);
						if (entries === undefined) {
							continue;
						}
						for (const entry of entries) {
							toRun.set(entry.targetId, entry);
						}
					}
				}

				const asyncEntries: ComputedTableEntry[] = [];
				for (const entry of toRun.values()) {
					const cached = rt._y?.[entry.sym];
					if (cached !== undefined) {
						runComputedEntry(entry, cached);
					} else {
						asyncEntries.push(entry);
					}
				}

				if (asyncEntries.length > 0) {
					void Promise.all(
						asyncEntries.map((entry) =>
							rt.resolveSymbol(entry.sym).then(
								(resolved) => {
									runComputedEntry(entry, resolved);
								},
								(err: unknown) => {
									dirtyTargets.delete(entry.targetId);
									console.error(`Kelva computed "${entry.sym}" failed:`, err);
								},
							),
						),
					);
				}

				const uniqueListeners = new Set<() => void>();
				for (const changedId of batchIds) {
					const listeners = watchers.get(changedId);
					if (listeners !== undefined && listeners.size > 0) {
						for (const listener of listeners) {
							uniqueListeners.add(listener);
						}
					}
				}
				for (const listener of uniqueListeners) {
					try {
						listener();
					} catch (err) {
						console.error('Kelva signal watcher failed:', err);
					}
				}
			}
		} finally {
			flushing = false;
		}
	};

	const scheduleFlush = (changedId: number): void => {
		markDependents(changedId);
		pendingChanged.add(changedId);
		if (!flushScheduled) {
			flushScheduled = true;
			queueMicrotask(flushPending);
		}
	};

	const readSignal = <T = unknown>(id: number): T => {
		if (dirtyTargets.has(id)) {
			flushPending();
		}
		if (rt.cowSignals.has(id)) {
			return rt.cowSignals.get(id) as T;
		}
		const frame = ensureFrame(id >>> 16);
		if (frame === undefined || frame.signalOff === 0) {
			return undefined as T;
		}
		const localId = id & 0xffff;
		if (localId >= frame.dv.getUint32(frame.signalOff, true)) {
			return undefined as T;
		}
		return dec(frame, frame.signalOff + 8 + localId * 16) as T;
	};

	const writeSignal = (id: number, v: unknown): void => {
		if (Object.is(readSignal(id), v)) {
			return;
		}
		rt.cowSignals.set(id, v);
		const frameId = id >>> 16;
		const frame = ensureFrame(frameId);
		const localId = id & 0xffff;
		if (frame !== undefined && frame.bindingOff !== 0 && frame.signalOff !== 0 && localId < frame.dv.getUint32(frame.signalOff, true)) {
			const dv = frame.dv;
			const bo = frame.bindingOff;
			const so = frame.signalOff + 8 + localId * 16;
			let st = dv.getUint32(so + 8, true);
			let cnt = dv.getUint16(so + 12, true);
			const sv = (v ?? '') as string;
			const tv = v == null || typeof v === 'boolean' ? '' : String(v);
			for (; cnt > 0; cnt -= 1, st += 1) {
				const b = bo + 8 + st * 12;
				const tid = dv.getUint32(b, true);
				const k = frame.bytes[b + 4] as number;
				const sp = dv.getUint32(b + 8, true);
				const nm = k > 1 ? utf8.decode(frame.bytes.subarray(frame.strPoolOff + sp, frame.strPoolOff + sp + dv.getUint16(b + 6, true))) : '';
				if (k === 1) {
					let runs = textRuns.get(frameId);
					if (runs === undefined) {
						runs = {};
						textRuns.set(frameId, runs);
					}
					let pts = runs[tid];
					if (pts === undefined) {
						const tro = frame.textRunOff;
						const ro = tro + dv.getUint32(tro + 8 + tid * 4, true);
						const el = elOf(frameId, dv.getUint32(ro, true));
						const n = dv.getUint16(ro + 6, true);
						if (el !== null) {
							let sum = 0;
							for (let j = n; j > 0; j -= 1) {
								sum |= dv.getUint16(ro + 8 + (j - 1) * 2, true);
							}
							const cn = el.childNodes[dv.getUint16(ro + 4, true)] as Text | undefined;
							let cur: Text = sum && cn?.splitText ? cn : el.insertBefore(new Text(), (cn as Node | undefined) ?? null);
							pts = runs[tid] = [cur];
							for (let j = 1; j < n; j += 1) {
								cur = cur.splitText(dv.getUint16(ro + 6 + j * 2, true));
								pts[j] = cur;
							}
						}
					}
					const pt = pts?.[sp];
					if (pt !== undefined) {
						pt.data = tv;
					}
				} else if (k > 5) {
					triggerStructural(tid, nm, v, frame, id);
				} else {
					const el = elOf(frameId, tid) as (Element & Record<string, unknown>) | null;
					if (el !== null) {
						if (k === 0) {
							el.textContent = tv;
						} else if (k < 4) {
							if (nm in el && (k > 2 || nm === 'value')) {
								if (k > 2) {
									el[nm] = Boolean(v);
								} else {
									const nextVal = String(sv);
									if (el[nm] !== nextVal) {
										el[nm] = nextVal;
									}
								}
							} else if (v == null || (k > 2 && !v)) {
								el.removeAttribute(nm);
							} else {
								el.setAttribute(nm, k > 2 ? '' : sv);
							}
						} else if (k < 5) {
							el.classList.toggle(nm, Boolean(v));
						} else {
							(el as unknown as HTMLElement).style.setProperty(nm, sv);
						}
					}
				}
			}
		}
		scheduleFlush(id);
		rt._w?.(id);
	};

	const readScope = (id: number): KbpScopeView | null => {
		const frame = ensureFrame(id >>> 16);
		if (frame === undefined || frame.scopeOff === 0) {
			return null;
		}
		const dv = frame.dv;
		const so = frame.scopeOff;
		const idx = id & 0xffff;
		if (idx >= dv.getUint32(so, true)) {
			return null;
		}
		const ro = so + dv.getUint32(so + 8 + idx * 4, true);
		const rp = dv.getUint32(ro, true);
		const comp = dv.getUint16(ro + 4, true) !== 0xffff;
		if (comp) {
			return {
				kind: 'component',
				frame,
				scopeId: id,
				parentScopeId: rp === 0xffffffff ? null : rp,
				sigIds: new Uint32Array(frame.buf, ro + 12, dv.getUint16(ro + 6, true)) as unknown as readonly number[],
			};
		}
		return { kind: 'lexical', frame, scopeId: id, parentScopeId: rp === 0xffffffff ? null : rp, readSlot: (j: number) => dec(frame, ro + 8 + j * 8) };
	};

	rt._pf = parseFrame;
	rt.readSignal = readSignal;
	rt.writeSignal = writeSignal;
	rt.readScope = readScope;
	rt.decodeB85 = decodeB85;
	rt.onSignalChange = (sigId: number, listener: () => void): (() => void) => {
		let set = watchers.get(sigId);
		if (set === undefined) {
			set = new Set<() => void>();
			watchers.set(sigId, set);
		}
		set.add(listener);
		return () => {
			set?.delete(listener);
			if (set?.size === 0) {
				watchers.delete(sigId);
			}
		};
	};
	rt._evict = (minFrameId: number): void => {
		const evictFrameMap = (m: Map<number, unknown>): void => {
			for (const fid of Array.from(m.keys())) {
				if (fid >= minFrameId) {
					m.delete(fid);
				}
			}
		};
		const evictSigKeys = (c: { keys(): Iterable<number>; delete(k: number): boolean }): void => {
			for (const sigId of Array.from(c.keys())) {
				if (sigId >>> 16 >= minFrameId) {
					c.delete(sigId);
				}
			}
		};
		evictFrameMap(textRuns);
		evictFrameMap(elCache);
		evictFrameMap(depToComputed);
		evictSigKeys(dirtyTargets);
		evictSigKeys(pendingChanged);
		evictSigKeys(watchers);
	};

	for (const frame of rt.frames.values()) {
		if (frame.computedOff !== 0 && !depToComputed.has(frame.frameId)) {
			indexComputed(frame);
		}
	}

	return rt;
}

export function resolveComponentScope(readScope: ((scopeId: number) => KbpScopeView | null) | undefined, scopeId: number): KbpComponentScopeView | null {
	const fn = readScope ?? ensureKbpRuntime()?.readScope;
	if (typeof fn !== 'function') {
		return null;
	}
	let scope = fn(scopeId);
	while (scope !== null && scope.kind === 'lexical' && scope.parentScopeId !== null) {
		scope = fn(scope.parentScopeId);
	}
	return scope !== null && scope.kind === 'component' ? scope : null;
}

function notifyKbpSignalRead(sigId: number, read: () => unknown, subscribe: (listener: () => void) => () => void, owner?: object): void {
	(globalThis as { __KELVA__?: { _ts?: (id: number, r: () => unknown, sub?: (listener: () => void) => () => void, owner?: object) => void } }).__KELVA__?._ts?.(
		sigId,
		read,
		subscribe,
		owner,
	);
}

function makeSignalSub(sigId: number, rt: KelvaRuntime | undefined, io?: SignalIO): (listener: () => void) => () => void {
	return (listener: () => void): (() => void) => {
		const ioSub = (io as (SignalIO & { onSignalChange?: (id: number, fn: () => void) => () => void }) | undefined)?.onSignalChange;
		if (typeof ioSub === 'function') {
			return ioSub.call(io, sigId, listener);
		}
		const activeRt = rt ?? ensureKbpRuntime();
		return typeof activeRt?.onSignalChange === 'function' ? activeRt.onSignalChange(sigId, listener) : () => {};
	};
}

export function createSignalProxy<T = unknown>(io: SignalIO, sigId: number): SignalProxy<T> {
	const read = (): T => io.readSignal<T>(sigId);
	const rawSub = makeSignalSub(sigId, ensureKbpRuntime(), io);
	return {
		[SIGNAL_KEY]: true,
		get value(): T {
			notifyKbpSignalRead(sigId, read, rawSub, io);
			return read();
		},
		set value(next: T) {
			io.writeSignal(sigId, next);
		},
		peek: read,
		subscribe(listener: (value: T) => void): () => void {
			return rawSub(() => listener(read()));
		},
	} as unknown as SignalProxy<T>;
}

export function createReadonlySignal<T = unknown>(readSignal: SignalReader, sigId: number): ReadonlySignalProxy<T> {
	const read = (): T => readSignal<T>(sigId);
	const rawSub = makeSignalSub(sigId, ensureKbpRuntime());
	return {
		[SIGNAL_KEY]: true,
		get value(): T {
			notifyKbpSignalRead(sigId, read, rawSub, readSignal);
			return read();
		},
		peek: read,
		subscribe(listener: (value: T) => void): () => void {
			return rawSub(() => listener(read()));
		},
	} as unknown as ReadonlySignalProxy<T>;
}

export function createStoreProxy<T extends Record<string, SignalProxy | undefined>>(fields: T): Record<string, unknown> {
	return new Proxy(fields as Record<string, unknown>, {
		get(target, prop) {
			const sig = typeof prop === 'string' && Object.hasOwn(target, prop) ? (target[prop] as SignalProxy | undefined) : undefined;
			return sig !== undefined ? sig.value : Reflect.get(target, prop);
		},
		set(target, prop, value) {
			const sig = typeof prop === 'string' && Object.hasOwn(target, prop) ? (target[prop] as SignalProxy | undefined) : undefined;
			if (sig !== undefined) {
				sig.value = value;
				return true;
			}
			return false;
		},
	});
}

export function createEffectHook(runtime: KelvaRuntime | undefined, depSigIds: readonly number[], run: () => unknown): () => void {
	const rt = ensureKbpRuntime(runtime);
	let cleanup: (() => void) | undefined;
	let disposed = false;

	const runCleanup = (): void => {
		if (typeof cleanup === 'function') {
			const prev = cleanup;
			cleanup = undefined;
			prev();
		}
	};

	const invoke = (): void => {
		if (disposed) {
			return;
		}
		runCleanup();
		const next = run();
		if (typeof next === 'function') {
			const fn = next as () => void;
			if (disposed) {
				fn();
			} else {
				cleanup = fn;
			}
		}
	};

	invoke();

	const unsubs: Array<() => void> = [];
	if (rt !== undefined && typeof rt.onSignalChange === 'function') {
		for (const sigId of depSigIds) {
			unsubs.push(rt.onSignalChange(sigId, invoke));
		}
	}

	return () => {
		if (disposed) {
			return;
		}
		disposed = true;
		for (const unsub of unsubs) {
			unsub();
		}
		unsubs.length = 0;
		runCleanup();
	};
}
