import type { KbpFrameView, KelvaRuntime } from '../loader';
import type { ServerHandle } from '../types';

export const KBP_MAGIC = 0x41564c4b; // "KLVA" LE
export const KBP_WIRE_VERSION = 1;
export const KBP_HEADER_LEN = 48;

export const SERVER_HANDLE_SYMBOL = Symbol.for('kelva.serverHandle');

export interface DecodedServerHandle<Name extends string = string> extends ServerHandle<Name> {
	readonly [SERVER_HANDLE_SYMBOL]: true;
	readonly mode: 1 | 2;
	readonly bytes: Uint8Array;
	readonly originNodeId?: number;
}

export function isServerHandle(value: unknown): value is DecodedServerHandle {
	if (typeof value !== 'object' || value === null) {
		return false;
	}
	const rec = value as Record<PropertyKey, unknown>;
	return rec[SERVER_HANDLE_SYMBOL] === true && (rec.mode === 1 || rec.mode === 2) && rec.bytes instanceof Uint8Array;
}

export type KbpFrameHeader = Omit<KbpFrameView, 'buf' | 'dv' | 'bytes'>;

export function readKbpHeader(dv: DataView): KbpFrameHeader {
	return {
		wireVersion: dv.getUint16(4, true),
		flags: dv.getUint16(6, true),
		buildHash: dv.getUint32(8, true),
		frameId: dv.getUint16(12, true),
		scopeOff: dv.getUint32(16, true),
		signalOff: dv.getUint32(20, true),
		computedOff: dv.getUint32(24, true),
		bindingOff: dv.getUint32(28, true),
		textRunOff: dv.getUint32(32, true),
		strPoolOff: dv.getUint32(36, true),
		handleOff: dv.getUint32(40, true),
		totalLen: dv.getUint32(44, true),
	};
}

export function validateKbpHeader(bytes: Uint8Array): KbpFrameHeader | null {
	if (bytes.byteLength < KBP_HEADER_LEN) {
		return null;
	}
	const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	if (dv.getUint32(0, true) !== KBP_MAGIC || dv.getUint16(4, true) !== KBP_WIRE_VERSION) {
		return null;
	}
	const header = readKbpHeader(dv);
	if (header.totalLen < KBP_HEADER_LEN || bytes.byteLength < header.totalLen) {
		return null;
	}
	return header;
}

export function parseKbpFrameView(input: ArrayBuffer | Uint8Array): KbpFrameView {
	const buf: ArrayBuffer =
		input instanceof Uint8Array
			? input.byteOffset === 0 && input.byteLength === input.buffer.byteLength && input.buffer instanceof ArrayBuffer
				? input.buffer
				: input.slice().buffer
			: input;
	if (buf.byteLength < KBP_HEADER_LEN) {
		throw new Error('Truncated KBP frame');
	}
	const dv = new DataView(buf);
	if (dv.getUint32(0, true) !== KBP_MAGIC) {
		throw new Error('Invalid KBP magic');
	}
	const header = readKbpHeader(dv);
	if (header.wireVersion !== KBP_WIRE_VERSION) {
		throw new Error(`Unsupported KBP wire version: ${header.wireVersion}`);
	}
	if (header.totalLen < KBP_HEADER_LEN || buf.byteLength < header.totalLen) {
		throw new Error('Truncated KBP frame');
	}
	return { buf, dv, bytes: new Uint8Array(buf), ...header };
}

export const RESERVED_KV_ATTRS = new Set([
	'mount',
	'replace',
	'delta',
	'base',
	'slot',
	'view',
	'layout',
	'link',
	'exact',
	'active-class',
	'prefetch',
	'anchor',
	'key',
	'ref',
	'error',
	'head',
	'speculation',
	'dev-overlay',
	'ev',
	'hash',
	'slot-depth',
	'layout-id',
	'island',
]);

export interface ComputedTableEntry {
	readonly targetId: number;
	readonly sym: string;
	readonly deps: Uint32Array;
}

let utf8Decoder: TextDecoder | null = null;
function getUtf8Decoder(): TextDecoder {
	utf8Decoder ??= new TextDecoder();
	return utf8Decoder;
}

export function getKelvaRuntime(): KelvaRuntime | undefined {
	const g = (globalThis as { __KELVA__?: KelvaRuntime }).__KELVA__;
	return g !== undefined && typeof g.pushFrame === 'function' ? g : undefined;
}

export function iterComputedEntries(frame: KbpFrameView, visitor: (entry: ComputedTableEntry) => void): void {
	const dv = frame.dv;
	const computedOff = dv.getUint32(24, true);
	if (computedOff === 0) {
		return;
	}
	const count = dv.getUint32(computedOff, true);
	let pos = computedOff + 8;
	for (let i = 0; i < count; i += 1) {
		const targetId = dv.getUint32(pos, true);
		const symOff = dv.getUint32(pos + 4, true);
		const symLen = dv.getUint16(pos + 8, true);
		const depCount = dv.getUint16(pos + 10, true);
		const deps = new Uint32Array(frame.buf, pos + 12, depCount);
		pos += 12 + depCount * 4;
		const sym = symLen > 0 ? getUtf8Decoder().decode(frame.bytes.subarray(frame.strPoolOff + symOff, frame.strPoolOff + symOff + symLen)) : '';
		visitor({ targetId, sym, deps });
	}
}

export function findOwnerScopeId(frame: KbpFrameView, sigId: number): number | null {
	const dv = frame.dv;
	const scopeOff = dv.getUint32(16, true);
	if (scopeOff === 0) {
		return null;
	}
	const count = dv.getUint32(scopeOff, true);
	for (let i = 0; i < count; i += 1) {
		const ro = scopeOff + dv.getUint32(scopeOff + 8 + i * 4, true);
		const schemaId = dv.getUint16(ro + 4, true);
		if (schemaId === 0xffff) {
			continue;
		}
		const sigCount = dv.getUint16(ro + 6, true);
		for (let j = 0; j < sigCount; j += 1) {
			if (dv.getUint32(ro + 12 + j * 4, true) === sigId) {
				return ((frame.frameId << 16) | i) >>> 0;
			}
		}
	}
	return null;
}

export function isKvEventAttr(attrName: string): boolean {
	if (!attrName.startsWith('data-kv-')) {
		return false;
	}
	const suffix = attrName.slice(8);
	return suffix.length > 0 && !RESERVED_KV_ATTRS.has(suffix);
}

export function scheduleIdle(cb: () => void, options?: { readonly timeout?: number; readonly fallbackDelay?: number }): () => void {
	const host = globalThis as { requestIdleCallback?: (fn: () => void, opts?: { readonly timeout?: number }) => number; cancelIdleCallback?: (handle: number) => void };
	if (typeof host.requestIdleCallback === 'function') {
		const handle = options?.timeout !== undefined ? host.requestIdleCallback(cb, { timeout: options.timeout }) : host.requestIdleCallback(cb);
		return () => {
			host.cancelIdleCallback?.(handle);
		};
	}
	const timer = setTimeout(cb, options?.fallbackDelay ?? 150);
	return () => {
		clearTimeout(timer);
	};
}
