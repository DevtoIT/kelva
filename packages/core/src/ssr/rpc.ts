import type { KelvaRuntime } from '../loader';
import type { StructFieldDescriptor } from './kbp';
import type { KelvaStreamChunk } from './stream';

import { decodeKbpSignal, getEnumSchema, getStructSchema, isKbpSignalRef, isServerHandle, parseKbpFrame } from './kbp';
import { getKelvaRuntime } from './runtime';
import { decodeKelvaStreamBuffer, KELVA_STREAM_CHUNK, parseKelvaStream } from './stream';

const KVRQ_MAGIC = 0x5152564b; // "KVRQ" LE
const KVRQ_WIRE_VERSION = 1;
const KVRQ_HEADER_LEN = 16;

const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

const TYPED_RPC_ARG = Symbol('kelva.typedRpcArg');

export type TypedRpcArgKind = 'i32' | 'u32' | 'f64' | 'i64' | 'struct' | 'enum';

export interface TypedRpcArg {
	readonly [TYPED_RPC_ARG]: TypedRpcArgKind;
	readonly value: unknown;
	readonly schemaId?: number;
}

export function rpcI32(value: number): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'i32', value: value | 0 };
}

export function rpcU32(value: number): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'u32', value: value >>> 0 };
}

export function rpcF64(value: number): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'f64', value };
}

export function rpcI64(value: bigint): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'i64', value };
}

export function rpcStruct(schemaId: number, value: object | null | undefined): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'struct', schemaId, value: value ?? null };
}

export function rpcEnum(schemaId: number, value: object): TypedRpcArg {
	return { [TYPED_RPC_ARG]: 'enum', schemaId, value };
}

function isTypedRpcArg(value: unknown): value is TypedRpcArg {
	return typeof value === 'object' && value !== null && TYPED_RPC_ARG in value;
}

export class KelvaSkewError extends Error {
	readonly status: number;

	constructor(status: number, message = 'Kelva build hash skew detected') {
		super(message);
		this.name = 'KelvaSkewError';
		this.status = status;
	}
}

export interface EncodedKvrq {
	readonly body: Uint8Array<ArrayBuffer>;
	readonly originNodeId?: number;
}

export interface RpcCallOptions {
	readonly endpoint?: string;
	readonly buildHash?: number;
	readonly signal?: AbortSignal;
	readonly headers?: Readonly<Record<string, string>>;
	readonly onSkew?: 'reload' | 'throw' | ((response: Response) => void);
	readonly fetch?: typeof fetch;
}

export interface RpcActionMeta<Args extends unknown[] = unknown[], _Ret = unknown> {
	readonly rpcId?: number;
	readonly formPath?: string;
	readonly decodeFormData?: (fd: FormData) => Args;
}

export type RpcAction<Args extends unknown[] = unknown[], Ret = unknown> = ((...args: Args) => Promise<Ret>) & RpcActionMeta<Args, Ret>;

const utf8Enc = new TextEncoder();
const utf8Dec = new TextDecoder();

class KvrqWriter {
	#buf: ArrayBuffer;
	#bytes: Uint8Array<ArrayBuffer>;
	#dv: DataView;
	#len: number;
	readonly #visiting = new Set<object>();
	originNodeId: number | undefined;

	constructor(argCount: number, buildHash: number, rpcId: number) {
		const initialCap = Math.max(256, KVRQ_HEADER_LEN + argCount * 8 + 64);
		this.#buf = new ArrayBuffer(initialCap);
		this.#bytes = new Uint8Array(this.#buf);
		this.#dv = new DataView(this.#buf);
		this.#len = KVRQ_HEADER_LEN + argCount * 8;

		this.#dv.setUint32(0, KVRQ_MAGIC, true);
		this.#dv.setUint16(4, KVRQ_WIRE_VERSION, true);
		this.#dv.setUint16(6, argCount, true);
		this.#dv.setUint32(8, buildHash >>> 0, true);
		this.#dv.setUint32(12, rpcId >>> 0, true);
	}

	#ensure(needed: number): void {
		if (needed <= this.#buf.byteLength) {
			return;
		}
		let cap = this.#buf.byteLength;
		while (cap < needed) {
			cap *= 2;
		}
		const nextBuf = new ArrayBuffer(cap);
		const nextBytes = new Uint8Array(nextBuf);
		nextBytes.set(this.#bytes.subarray(0, this.#len));
		this.#buf = nextBuf;
		this.#bytes = nextBytes;
		this.#dv = new DataView(nextBuf);
	}

	#align(align: number): number {
		const rem = this.#len % align;
		if (rem !== 0) {
			const nextLen = this.#len + (align - rem);
			this.#ensure(nextLen);
			this.#bytes.fill(0, this.#len, nextLen);
			this.#len = nextLen;
		}
		return this.#len;
	}

	#reserve(align: number, size: number): number {
		const off = this.#align(align);
		this.#ensure(off + size);
		if (size > 0) {
			this.#bytes.fill(0, off, off + size);
		}
		this.#len = off + size;
		return off;
	}

	#writeSlot(slotOff: number, tag: number, subtype: number, meta: number, payload: number): void {
		this.#dv.setUint8(slotOff, tag);
		this.#dv.setUint8(slotOff + 1, subtype);
		this.#dv.setUint16(slotOff + 2, meta, true);
		this.#dv.setUint32(slotOff + 4, payload >>> 0, true);
	}

	#writeF64(slotOff: number, value: number): void {
		const off = this.#reserve(8, 8);
		this.#dv.setFloat64(off, value, true);
		this.#writeSlot(slotOff, 0x03, 0, 0, off);
	}

	#writeI64(slotOff: number, value: bigint): void {
		const off = this.#reserve(8, 8);
		this.#dv.setBigInt64(off, value, true);
		this.#writeSlot(slotOff, 0x04, 0, 1, off);
	}

	#writeLengthPrefixedBytes(slotOff: number, tag: number, subtype: number, meta: number, data: Uint8Array): void {
		const off = this.#reserve(4, 4 + data.byteLength);
		this.#dv.setUint32(off, data.byteLength, true);
		this.#bytes.set(data, off + 4);
		this.#writeSlot(slotOff, tag, subtype, meta, off);
	}

	#withCycleGuard<T>(obj: object, fn: () => T): T {
		if (this.#visiting.has(obj)) {
			throw new TypeError('Circular reference cannot be encoded in KVRQ RPC');
		}
		this.#visiting.add(obj);
		try {
			return fn();
		} finally {
			this.#visiting.delete(obj);
		}
	}

	#writeFields(baseOff: number, fields: readonly StructFieldDescriptor[], record: Record<string, unknown>): void {
		for (const field of fields) {
			const pos = baseOff + field.offset;
			const rawVal = record[field.name];
			if (field.type.kind === 'slot') {
				this.encodeArg(pos, rawVal);
				continue;
			}
			const val = isTypedRpcArg(rawVal) ? rawVal.value : rawVal;
			switch (field.type.kind) {
				case 'bool':
					this.#dv.setUint8(pos, val ? 1 : 0);
					break;
				case 'i32':
					this.#dv.setInt32(pos, typeof val === 'bigint' ? Number(val) | 0 : Number(val ?? 0) | 0, true);
					break;
				case 'u32':
					this.#dv.setUint32(pos, typeof val === 'bigint' ? Number(val) >>> 0 : Number(val ?? 0) >>> 0, true);
					break;
				case 'f64':
					this.#dv.setFloat64(pos, Number(val ?? 0), true);
					break;
				case 'i64': {
					const bi = typeof val === 'bigint' ? val : BigInt(Math.trunc(Number(val ?? 0)));
					this.#dv.setBigInt64(pos, bi, true);
					break;
				}
				case 'timestamp': {
					const ms = val instanceof Date ? val.getTime() : Number(val ?? 0);
					if (!Number.isFinite(ms)) {
						throw new TypeError(`Invalid Date in KVRQ struct field "${field.name}"`);
					}
					this.#dv.setBigInt64(pos, BigInt(Math.trunc(ms)), true);
					break;
				}
				case 'structRef': {
					if (val === null || val === undefined) {
						this.#dv.setUint32(pos, 0, true);
					} else if (typeof val === 'object') {
						const nestedOff = this.#encodeStructBody(field.type.schemaId, val as Record<string, unknown>);
						this.#dv.setUint32(pos, nestedOff >>> 0, true);
					} else {
						throw new TypeError(`Expected object or null for struct field "${field.name}"`);
					}
					break;
				}
			}
		}
	}

	#encodeStructBody(schemaId: number, value: Record<string, unknown>): number {
		const schema = getStructSchema(schemaId);
		if (schema === undefined) {
			throw new Error(`Unregistered KVRQ struct schemaId ${schemaId}`);
		}
		return this.#withCycleGuard(value, () => {
			const off = this.#reserve(8, schema.byteSize);
			if (schema.byteSize > 0 && schema.fields.length > 0) {
				this.#writeFields(off, schema.fields, value);
			}
			return off;
		});
	}

	#encodeStructSlot(slotOff: number, schemaId: number, value: unknown): void {
		if (value === null || value === undefined) {
			this.#writeSlot(slotOff, 0x0b, 0, schemaId, 0);
			return;
		}
		if (typeof value !== 'object') {
			throw new TypeError(`Expected object or null for KVRQ struct schemaId ${schemaId}`);
		}
		const off = this.#encodeStructBody(schemaId, value as Record<string, unknown>);
		this.#writeSlot(slotOff, 0x0b, 0, schemaId, off);
	}

	#encodeEnumSlot(slotOff: number, schemaId: number, value: unknown): void {
		const schema = getEnumSchema(schemaId);
		if (schema === undefined) {
			throw new Error(`Unregistered KVRQ enum schemaId ${schemaId}`);
		}
		if (typeof value !== 'object' || value === null) {
			throw new TypeError(`Expected tagged object for KVRQ enum schemaId ${schemaId}`);
		}
		const rec = value as Record<string, unknown>;
		const tagField = schema.tagField ?? 'kind';
		const tagVal = rec[tagField];
		const variantIdx = schema.variants.findIndex((v) => v.tag === tagVal);
		if (variantIdx < 0) {
			throw new TypeError(`Unknown variant "${String(tagVal)}" for KVRQ enum schemaId ${schemaId}`);
		}
		const variant = schema.variants[variantIdx];
		if (variant === undefined || variant.payloadKind === 'none') {
			this.#writeSlot(slotOff, 0x0c, variantIdx, schemaId, 0);
			return;
		}
		this.#withCycleGuard(rec, () => {
			if (variant.fields !== undefined && variant.fields.length > 0) {
				const off = this.#reserve(8, variant.byteSize ?? 0);
				this.#writeFields(off, variant.fields, rec);
				this.#writeSlot(slotOff, 0x0c, variantIdx, schemaId, off);
			} else if (variant.payloadKind === 'struct' && variant.payloadSchemaId !== undefined) {
				this.#writeSlot(slotOff, 0x0c, variantIdx, schemaId, this.#encodeStructBody(variant.payloadSchemaId, rec));
			} else if (variant.payloadKind === 'slot') {
				const off = this.#reserve(8, 8);
				this.encodeArg(off, rec.value);
				this.#writeSlot(slotOff, 0x0c, variantIdx, schemaId, off);
			} else {
				this.#writeSlot(slotOff, 0x0c, variantIdx, schemaId, 0);
			}
		});
	}

	#encodeCollection(slotOff: number, value: object, tag: number, meta: number, len: number, itemBytes: number, writeItems: (itemsOff: number) => void): void {
		this.#withCycleGuard(value, () => {
			const off = this.#reserve(8, 8 + len * itemBytes);
			this.#dv.setUint32(off, len, true);
			this.#dv.setUint32(off + 4, 0, true);
			this.#writeSlot(slotOff, tag, 0, meta, off);
			writeItems(off + 8);
		});
	}

	encodeArg(slotOff: number, value: unknown): void {
		if (value === null) {
			this.#writeSlot(slotOff, 0x00, 0, 0, 0);
			return;
		}
		if (value === undefined) {
			this.#writeSlot(slotOff, 0x00, 1, 0, 0);
			return;
		}
		if (typeof value === 'boolean') {
			this.#writeSlot(slotOff, 0x01, 0, 0, value ? 1 : 0);
			return;
		}
		if (isTypedRpcArg(value)) {
			const kind = value[TYPED_RPC_ARG];
			if (kind === 'i32') {
				this.#writeSlot(slotOff, 0x02, 0, 0, (value.value as number) | 0);
			} else if (kind === 'u32') {
				this.#writeSlot(slotOff, 0x02, 1, 0, (value.value as number) >>> 0);
			} else if (kind === 'f64') {
				this.#writeF64(slotOff, value.value as number);
			} else if (kind === 'i64') {
				this.#writeI64(slotOff, value.value as bigint);
			} else if (kind === 'struct') {
				this.#encodeStructSlot(slotOff, value.schemaId as number, value.value);
			} else if (kind === 'enum') {
				this.#encodeEnumSlot(slotOff, value.schemaId as number, value.value);
			}
			return;
		}
		if (typeof value === 'number') {
			if (Number.isInteger(value) && !Object.is(value, -0) && value >= -0x80000000 && value <= 0x7fffffff) {
				this.#writeSlot(slotOff, 0x02, 0, 0, value | 0);
			} else {
				this.#writeF64(slotOff, value);
			}
			return;
		}
		if (typeof value === 'bigint') {
			if (value >= I64_MIN && value <= I64_MAX) {
				this.#writeI64(slotOff, value);
				return;
			}
			const negative = value < 0n;
			let mag = negative ? -value : value;
			const limbs: bigint[] = [];
			while (mag > 0n) {
				limbs.push(mag & 0xffffffffffffffffn);
				mag >>= 64n;
			}
			const off = this.#reserve(8, limbs.length * 8);
			for (let i = 0; i < limbs.length; i += 1) {
				this.#dv.setBigUint64(off + i * 8, limbs[i] as bigint, true);
			}
			this.#writeSlot(slotOff, 0x04, negative ? 2 : 1, limbs.length, off);
			return;
		}
		if (value instanceof Date) {
			const ts = value.getTime();
			if (!Number.isFinite(ts)) {
				throw new TypeError('Invalid Date cannot be encoded in KVRQ RPC');
			}
			const off = this.#reserve(8, 8);
			this.#dv.setBigInt64(off, BigInt(Math.trunc(ts)), true);
			this.#writeSlot(slotOff, 0x05, 0, 0, off);
			return;
		}
		if (typeof value === 'string') {
			if (value.length === 0) {
				this.#writeSlot(slotOff, 0x06, 0, 0, 0);
				return;
			}
			const encoded = utf8Enc.encode(value);
			if (encoded.byteLength < 0xffff) {
				const off = this.#reserve(1, encoded.byteLength);
				this.#bytes.set(encoded, off);
				this.#writeSlot(slotOff, 0x06, 0, encoded.byteLength, off);
			} else {
				this.#writeLengthPrefixedBytes(slotOff, 0x06, 0, 0xffff, encoded);
			}
			return;
		}
		if (value instanceof Uint8Array) {
			this.#writeLengthPrefixedBytes(slotOff, 0x07, 0, 0, value);
			return;
		}
		if (isServerHandle(value)) {
			const sealed = value.bytes;
			this.#writeLengthPrefixedBytes(slotOff, 0x0f, value.mode, 0, sealed);
			if (value.mode === 2 && this.originNodeId === undefined) {
				if (value.originNodeId !== undefined) {
					this.originNodeId = value.originNodeId;
				} else if (sealed.byteLength >= 8) {
					this.originNodeId = new DataView(sealed.buffer, sealed.byteOffset, sealed.byteLength).getUint32(4, true);
				}
			}
			return;
		}
		if (isKbpSignalRef(value)) {
			this.#writeSlot(slotOff, 0x0e, 0, 0, value.id);
			return;
		}
		if (Array.isArray(value)) {
			this.#encodeCollection(slotOff, value, 0x08, 8, value.length, 8, (itemsOff) => {
				for (let i = 0; i < value.length; i += 1) {
					this.encodeArg(itemsOff + i * 8, value[i]);
				}
			});
			return;
		}
		if (value instanceof Map) {
			this.#encodeCollection(slotOff, value, 0x09, 0, value.size, 16, (itemsOff) => {
				let idx = 0;
				for (const [k, v] of value) {
					const pairOff = itemsOff + idx * 16;
					this.encodeArg(pairOff, k);
					this.encodeArg(pairOff + 8, v);
					idx += 1;
				}
			});
			return;
		}
		if (value instanceof Set) {
			this.#encodeCollection(slotOff, value, 0x0a, 0, value.size, 8, (itemsOff) => {
				let idx = 0;
				for (const item of value) {
					this.encodeArg(itemsOff + idx * 8, item);
					idx += 1;
				}
			});
			return;
		}
		throw new TypeError(`Unsupported KVRQ RPC argument type: ${typeof value}`);
	}

	finish(): EncodedKvrq {
		this.#align(8);
		const body = this.#bytes.slice(0, this.#len);
		return this.originNodeId !== undefined ? { body, originNodeId: this.originNodeId } : { body };
	}
}

export function encodeKvrq(rpcId: number, args: readonly unknown[] = [], buildHash?: number): EncodedKvrq {
	const resolvedHash = buildHash ?? getKelvaRuntime()?.buildHash ?? 0;
	const writer = new KvrqWriter(args.length, resolvedHash, rpcId);
	for (let i = 0; i < args.length; i += 1) {
		writer.encodeArg(KVRQ_HEADER_LEN + i * 8, args[i]);
	}
	return writer.finish();
}

function readActiveLayoutIds(): string {
	if (typeof document === 'undefined' || typeof document.querySelectorAll !== 'function') {
		return '';
	}
	const elements = document.querySelectorAll('[data-kv-layout-id]');
	if (elements.length === 0) {
		return '';
	}
	const entries: Array<{ readonly depth: number; readonly order: number; readonly id: string }> = [];
	let order = 0;
	for (const el of elements) {
		const id = el.getAttribute('data-kv-layout-id')?.trim() ?? '';
		if (id.length > 0) {
			const rawDepth = el.getAttribute('data-kv-slot-depth');
			const parsedDepth = rawDepth !== null ? Number.parseInt(rawDepth, 10) : Number.NaN;
			entries.push({ depth: Number.isNaN(parsedDepth) ? Number.MAX_SAFE_INTEGER : parsedDepth, order, id });
			order += 1;
		}
	}
	if (entries.length === 0) {
		return '';
	}
	entries.sort((a, b) => (a.depth !== b.depth ? a.depth - b.depth : a.order - b.order));
	return entries.map((item) => item.id).join(',');
}

export async function callRpc<T = unknown>(rpcId: number, args: readonly unknown[] = [], options?: RpcCallOptions): Promise<T> {
	const encoded = encodeKvrq(rpcId, args, options?.buildHash);
	const headers = new Headers(options?.headers);
	headers.set('content-type', 'application/x-kelva-rpc');
	if (encoded.originNodeId !== undefined) {
		headers.set('x-kelva-node', String(encoded.originNodeId));
	}
	if (typeof window !== 'undefined') {
		if (!headers.has('x-kelva-route') && window.location !== undefined) {
			headers.set('x-kelva-route', `${window.location.pathname}${window.location.search}`);
		}
		if (!headers.has('x-kelva-layouts')) {
			const layouts = readActiveLayoutIds();
			if (layouts.length > 0) {
				headers.set('x-kelva-layouts', layouts);
			}
		}
	}
	const requestedRoute = headers.get('x-kelva-route');

	const fetchFn = options?.fetch ?? globalThis.fetch;
	const response = await fetchFn(options?.endpoint ?? '/_kv/rpc', { method: 'POST', headers, body: encoded.body, signal: options?.signal });

	if (response.headers.get('x-kelva-skew') === '1') {
		const mode = options?.onSkew ?? 'reload';
		if (typeof mode === 'function') {
			mode(response);
		} else if (mode === 'reload' && typeof window !== 'undefined') {
			window.location.reload();
		}
		throw new KelvaSkewError(response.status);
	}

	if (!response.ok) {
		throw new Error(`Kelva RPC ${rpcId} failed with HTTP ${response.status}`);
	}

	const hostRt = (globalThis as { __KELVA__?: KelvaRuntime }).__KELVA__;
	const redirectUrl = response.headers.get('x-kelva-redirect');
	const isRevalidated = response.headers.get('x-kelva-revalidated') === '1';
	const revalidatedPath = response.headers.get('x-kelva-revalidated-path');
	const expectedRoute = revalidatedPath !== null && revalidatedPath.length > 0 ? revalidatedPath : requestedRoute;
	const routeMatches = (): boolean =>
		expectedRoute === null || typeof window === 'undefined' || window.location === undefined || `${window.location.pathname}${window.location.search}` === expectedRoute;
	const shouldApplyRevalidation = isRevalidated && (redirectUrl === null || redirectUrl.length === 0) && routeMatches();
	if (isRevalidated && !shouldApplyRevalidation) {
		hostRt?._invalidateStreamCache?.();
	}
	const sink = shouldApplyRevalidation ? (hostRt?._applyRevalidatedStream?.(response.headers) ?? null) : null;

	let hasValue = false;
	let result: unknown;
	let ended = false;

	const onStreamChunk = async (chunk: KelvaStreamChunk): Promise<void> => {
		if (chunk.kind === KELVA_STREAM_CHUNK.RpcValue) {
			const frame = parseKbpFrame(chunk.payload);
			result = decodeKbpSignal(frame, 0);
			hasValue = true;
			return;
		}
		if (chunk.kind === KELVA_STREAM_CHUNK.BoundaryError) {
			if (!isRevalidated || (!hasValue && chunk.frameId === 0)) {
				throw new Error(utf8Dec.decode(chunk.payload) || 'RPC boundary error');
			}
			await sink?.onChunk(chunk);
			return;
		}
		if (chunk.kind === KELVA_STREAM_CHUNK.StreamEnd) {
			ended = true;
			await sink?.onChunk(chunk);
			return;
		}
		if (isRevalidated && (chunk.kind === KELVA_STREAM_CHUNK.HtmlShell || chunk.kind === KELVA_STREAM_CHUNK.KbpFrame || chunk.kind === KELVA_STREAM_CHUNK.AsyncHtmlSwap)) {
			await sink?.onChunk(chunk);
		}
	};

	try {
		if (response.body !== null) {
			const streamResult = await parseKelvaStream(response.body, { onChunk: onStreamChunk }, options?.signal);
			if (options?.signal?.aborted) {
				throw options.signal.reason ?? new DOMException('Aborted', 'AbortError');
			}
			if (!streamResult.ended) {
				ended = false;
			}
		} else {
			const raw = new Uint8Array(await response.arrayBuffer());
			const decoded = decodeKelvaStreamBuffer(raw);
			for (const chunk of decoded.chunks) {
				await onStreamChunk(chunk);
			}
			ended = decoded.ended;
		}
	} finally {
		if (sink !== null) {
			await sink.finish();
		}
	}

	if (!ended) {
		throw new Error('RPC response stream terminated without StreamEnd');
	}

	if (sink === null && shouldApplyRevalidation && routeMatches()) {
		const refreshNav = hostRt?._refreshNav ?? (globalThis as { __KELVA_NAV_REFRESH__?: () => Promise<void> }).__KELVA_NAV_REFRESH__;
		if (typeof refreshNav === 'function') {
			await refreshNav();
		} else if (typeof window !== 'undefined') {
			window.location.reload();
		}
	}

	if (redirectUrl !== null && redirectUrl.length > 0) {
		const nav = (globalThis as { __KELVA__?: KelvaRuntime }).__KELVA__?._nav;
		if (typeof nav === 'function') {
			await nav(redirectUrl);
		} else if (typeof window !== 'undefined') {
			try {
				const parsed = new URL(redirectUrl, window.location.href);
				if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
					window.location.assign(parsed.href);
				}
			} catch {}
		}
	}

	return (hasValue ? result : undefined) as T;
}
