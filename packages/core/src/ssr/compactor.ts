import type { KbpFrameView, KelvaRuntime } from '../loader';

import { getKelvaRuntime, isServerHandle, SERVER_HANDLE_SYMBOL, scheduleIdle } from './runtime';

const DETACH_STRUCT_SYMBOL = Symbol.for('kelva.detachStruct');

type DetachStructFn = (retiredBuffers: ReadonlySet<ArrayBuffer>) => Record<string, unknown> | null;

export const DEFAULT_COMPACT_THRESHOLD = 12;

export interface CompactionStats {
	readonly compactedFrames: number;
	readonly detachedViews: number;
}

export interface MemoryCompactorOptions {
	readonly threshold?: number;
	readonly runtime?: KelvaRuntime;
	readonly onCompact?: (stats: CompactionStats) => void;
}

export interface MemoryCompactor {
	readonly threshold: number;
	recordNavigation(retiredFrames?: readonly KbpFrameView[]): void;
	compact(): CompactionStats;
	dispose(): void;
}

function isPlainObject(value: object): value is Record<string, unknown> {
	const proto = Object.getPrototypeOf(value) as unknown;
	return proto === Object.prototype || proto === null;
}

function detachValue(value: unknown, retiredBuffers: Set<ArrayBuffer>, counters: { detached: number }, visited: WeakMap<object, unknown>): unknown {
	if (typeof value !== 'object' || value === null) {
		return value;
	}
	const seen = visited.get(value);
	if (seen !== undefined) {
		return seen;
	}
	if (value instanceof Uint8Array) {
		if (value.buffer instanceof ArrayBuffer && retiredBuffers.has(value.buffer)) {
			counters.detached += 1;
			const copy = value.slice();
			visited.set(value, copy);
			return copy;
		}
		return value;
	}
	if (isServerHandle(value)) {
		if (value.bytes.buffer instanceof ArrayBuffer && retiredBuffers.has(value.bytes.buffer)) {
			counters.detached += 1;
			const copy = {
				[SERVER_HANDLE_SYMBOL]: true,
				mode: value.mode,
				bytes: value.bytes.slice(),
				...(value.originNodeId !== undefined ? { originNodeId: value.originNodeId } : {}),
			};
			visited.set(value, copy);
			return copy;
		}
		return value;
	}
	const detachFn = (value as Record<symbol, unknown>)[DETACH_STRUCT_SYMBOL];
	if (typeof detachFn === 'function') {
		const detached = (detachFn as DetachStructFn).call(value, retiredBuffers);
		if (detached !== null) {
			counters.detached += 1;
			visited.set(value, detached);
			for (const key of Object.keys(detached)) {
				const current = detached[key];
				const next = detachValue(current, retiredBuffers, counters, visited);
				if (next !== current) {
					detached[key] = next;
				}
			}
			return detached;
		}
		return value;
	}
	if (Array.isArray(value)) {
		visited.set(value, value);
		for (let i = 0; i < value.length; i += 1) {
			const next = detachValue(value[i], retiredBuffers, counters, visited);
			if (next !== value[i]) {
				value[i] = next;
			}
		}
		return value;
	}
	if (value instanceof Map) {
		visited.set(value, value);
		for (const [k, v] of Array.from(value.entries())) {
			const nextK = detachValue(k, retiredBuffers, counters, visited);
			const nextV = detachValue(v, retiredBuffers, counters, visited);
			if (nextK !== k) {
				value.delete(k);
				value.set(nextK, nextV);
			} else if (nextV !== v) {
				value.set(k, nextV);
			}
		}
		return value;
	}
	if (value instanceof Set) {
		visited.set(value, value);
		for (const item of Array.from(value.values())) {
			const next = detachValue(item, retiredBuffers, counters, visited);
			if (next !== item) {
				value.delete(item);
				value.add(next);
			}
		}
		return value;
	}
	if (isPlainObject(value)) {
		visited.set(value, value);
		for (const key of Object.keys(value)) {
			const current = value[key];
			const next = detachValue(current, retiredBuffers, counters, visited);
			if (next !== current) {
				value[key] = next;
			}
		}
	}
	return value;
}

export function compactRuntimeMemory(runtime: KelvaRuntime, retiredFrames: Iterable<KbpFrameView>): CompactionStats {
	const activeBuffers = new Set<ArrayBuffer>();
	for (const activeFrame of runtime.frames.values()) {
		activeBuffers.add(activeFrame.buf);
	}

	const retiredList = Array.from(retiredFrames);
	const retiredBuffers = new Set<ArrayBuffer>();
	for (const frame of retiredList) {
		if (!activeBuffers.has(frame.buf)) {
			retiredBuffers.add(frame.buf);
		}
	}

	const counters = { detached: 0 };
	if (retiredBuffers.size > 0) {
		const visited = new WeakMap<object, unknown>();
		for (const [sigId, val] of runtime.cowSignals) {
			const next = detachValue(val, retiredBuffers, counters, visited);
			if (next !== val) {
				runtime.cowSignals.set(sigId, next);
			}
		}
		for (const [mountId, scopeVal] of runtime.scopes) {
			const next = detachValue(scopeVal, retiredBuffers, counters, visited);
			if (next !== scopeVal) {
				runtime.scopes.set(mountId, next);
			}
		}
	}

	return { compactedFrames: retiredList.length, detachedViews: counters.detached };
}

export function createMemoryCompactor(options?: MemoryCompactorOptions): MemoryCompactor {
	const threshold = Math.max(1, options?.threshold ?? DEFAULT_COMPACT_THRESHOLD);
	const runtime = options?.runtime ?? getKelvaRuntime();
	const retiredFrames = new Set<KbpFrameView>();
	let navCount = 0;
	let cancelScheduledIdle: (() => void) | null = null;
	let disposed = false;

	function cancelScheduled(): void {
		if (cancelScheduledIdle !== null) {
			cancelScheduledIdle();
			cancelScheduledIdle = null;
		}
	}

	function compact(): CompactionStats {
		cancelScheduled();
		const targetFrames = Array.from(retiredFrames);
		retiredFrames.clear();
		if (runtime === undefined) {
			const empty: CompactionStats = { compactedFrames: 0, detachedViews: 0 };
			options?.onCompact?.(empty);
			return empty;
		}
		const stats = compactRuntimeMemory(runtime, targetFrames);
		options?.onCompact?.(stats);
		return stats;
	}

	function scheduleCompact(): void {
		if (disposed || cancelScheduledIdle !== null) {
			return;
		}
		cancelScheduledIdle = scheduleIdle(
			() => {
				cancelScheduledIdle = null;
				if (!disposed) {
					compact();
				}
			},
			{ fallbackDelay: 0 },
		);
	}

	function recordNavigation(retired?: readonly KbpFrameView[]): void {
		if (disposed) {
			return;
		}
		if (retired !== undefined) {
			for (const frame of retired) {
				retiredFrames.add(frame);
			}
		}
		navCount += 1;
		if (navCount >= threshold) {
			navCount = 0;
			scheduleCompact();
		}
	}

	const unsubscribe =
		typeof runtime?.onSoftNav === 'function'
			? runtime.onSoftNav((retired) => {
					recordNavigation(retired);
				})
			: undefined;

	return {
		threshold,
		recordNavigation,
		compact,
		dispose(): void {
			if (disposed) {
				return;
			}
			disposed = true;
			cancelScheduled();
			unsubscribe?.();
			retiredFrames.clear();
		},
	};
}
