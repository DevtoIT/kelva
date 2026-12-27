import type { KbpFrameView, KelvaRuntime } from '../loader';
import type { ReadonlySignal } from '../signal';
import type { DecodedServerHandle, KbpFrameHeader } from './runtime';

import { getKelvaRuntime, isServerHandle, KBP_HEADER_LEN, KBP_MAGIC, KBP_WIRE_VERSION, parseKbpFrameView, readKbpHeader, SERVER_HANDLE_SYMBOL, validateKbpHeader } from './runtime';

export type { DecodedServerHandle, KbpFrameHeader };
export { getKelvaRuntime, isServerHandle, KBP_HEADER_LEN, KBP_MAGIC, KBP_WIRE_VERSION, readKbpHeader, SERVER_HANDLE_SYMBOL, validateKbpHeader };

const SIGNAL_KEY = Symbol.for('kelva.signal');
export const SIGNAL_REF_SYMBOL = Symbol.for('kelva.signalRef');

export interface KbpSignalRef<T = unknown> extends ReadonlySignal<T> {
	readonly [SIGNAL_REF_SYMBOL]: true;
	readonly id: number;
	value: T;
	peek(): T;
	subscribe(listener: (value: T) => void): () => void;
}

export type StructFieldType =
	| { readonly kind: 'bool' }
	| { readonly kind: 'i32' }
	| { readonly kind: 'u32' }
	| { readonly kind: 'f64' }
	| { readonly kind: 'i64' }
	| { readonly kind: 'timestamp' }
	| { readonly kind: 'slot' }
	| { readonly kind: 'structRef'; readonly schemaId: number };

export interface StructFieldDescriptor {
	readonly name: string;
	readonly offset: number;
	readonly type: StructFieldType;
}

export interface StructSchema {
	readonly schemaId: number;
	readonly byteSize: number;
	readonly fields: readonly StructFieldDescriptor[];
}

export interface EnumVariantDescriptor {
	readonly tag: string;
	readonly payloadKind?: 'none' | 'slot' | 'struct' | 'fields';
	readonly payloadSchemaId?: number;
	readonly byteSize?: number;
	readonly fields?: readonly StructFieldDescriptor[];
}

export interface EnumSchema {
	readonly schemaId: number;
	readonly tagField?: string;
	readonly variants: readonly EnumVariantDescriptor[];
}

export type ManifestType =
	| 'bool'
	| 'i32'
	| 'u32'
	| 'i64'
	| 'f64'
	| 'timestamp'
	| 'str'
	| 'utf8_str'
	| 'trusted_html'
	| 'bytes'
	| 'slot'
	| { readonly kind: string; readonly schema_id?: number; readonly schemaId?: number; readonly inner?: ManifestType }
	| { readonly struct: number }
	| { readonly option: ManifestType }
	| Record<string, unknown>;

export interface ManifestStructField {
	readonly name: string;
	readonly offset: number;
	readonly ty: ManifestType;
}

export interface ManifestStructSchema {
	readonly schema_id: number;
	readonly name?: string;
	readonly byte_size: number;
	readonly fields: readonly ManifestStructField[];
}

export interface ManifestEnumVariant {
	readonly tag?: number | string;
	readonly name?: string;
	readonly tag_value?: string;
	readonly byte_size?: number;
	readonly fields?: readonly ManifestStructField[];
	readonly payload?: ManifestType | null;
}

export interface ManifestEnumSchema {
	readonly schema_id: number;
	readonly name?: string;
	readonly tag_field?: string;
	readonly variants: readonly ManifestEnumVariant[];
}

interface StructInstanceBacking {
	readonly frame: KbpFrameView;
	readonly offset: number;
	readonly schema: StructSchema;
	readonly ctx: DecodeContext;
	readonly cache: Record<string, unknown>;
}

export interface DecodeContext {
	readonly objects: Map<number, object>;
	depth?: number;
}

const MAX_DECODE_DEPTH = 64;

function getFrameLimit(frame: KbpFrameView): number {
	return typeof frame.totalLen === 'number' && frame.totalLen > 0 ? Math.min(frame.totalLen, frame.bytes.length) : frame.bytes.length;
}

function assertRange(frame: KbpFrameView, offset: number, byteLength: number, label: string): void {
	const limit = getFrameLimit(frame);
	if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(byteLength) || offset < 0 || byteLength < 0 || offset + byteLength > limit) {
		throw new RangeError(`KBP ${label} out of bounds (offset=${offset}, len=${byteLength}, limit=${limit})`);
	}
}

const STRUCT_BACKING = Symbol('kelva.structBacking');
const DETACH_STRUCT_SYMBOL = Symbol.for('kelva.detachStruct');
const utf8 = new TextDecoder();
const structSchemas = new Map<number, StructSchema>();
const structProtos = new Map<number, object>();
const enumSchemas = new Map<number, EnumSchema>();
const structCache = new WeakMap<KbpFrameView, Map<number, object>>();
const frameDecodeContexts = new WeakMap<KbpFrameView, DecodeContext>();

function getFrameDecodeContext(frame: KbpFrameView): DecodeContext {
	let ctx = frameDecodeContexts.get(frame);
	if (ctx === undefined) {
		ctx = { objects: new Map<number, object>() };
		frameDecodeContexts.set(frame, ctx);
	}
	return ctx;
}

export function isKbpSignalRef(value: unknown): value is KbpSignalRef {
	return typeof value === 'object' && value !== null && (value as Record<PropertyKey, unknown>)[SIGNAL_REF_SYMBOL] === true;
}

export function isKbpStructInstance(value: unknown): boolean {
	return typeof value === 'object' && value !== null && STRUCT_BACKING in value;
}

export function detachKbpStruct(value: object, retiredBuffers: ReadonlySet<ArrayBuffer>): Record<string, unknown> | null {
	const backing = (value as Record<symbol, StructInstanceBacking | undefined>)[STRUCT_BACKING];
	if (backing === undefined || !retiredBuffers.has(backing.frame.buf)) {
		return null;
	}
	const plain: Record<string, unknown> = {};
	for (const field of backing.schema.fields) {
		plain[field.name] = readStructField(backing, field);
	}
	for (const key of Object.keys(value)) {
		plain[key] = (value as Record<string, unknown>)[key];
	}
	return plain;
}

export function parseKbpFrame(input: ArrayBuffer | Uint8Array): KbpFrameView {
	return parseKbpFrameView(input);
}

function readUtf8Str(frame: KbpFrameView, meta: number, payload: number): string {
	if (meta === 0) {
		return '';
	}
	if (meta === 0xffff) {
		const start = frame.strPoolOff + payload;
		assertRange(frame, start, 4, 'long string length');
		const len = frame.dv.getUint32(start, true);
		assertRange(frame, start + 4, len, 'long string data');
		return utf8.decode(frame.bytes.subarray(start + 4, start + 4 + len));
	}
	const start = frame.strPoolOff + payload;
	assertRange(frame, start, meta, 'string data');
	return utf8.decode(frame.bytes.subarray(start, start + meta));
}

function readBigInt(frame: KbpFrameView, subtype: number, limbCount: number, payload: number): bigint {
	const dv = frame.dv;
	if (subtype === 0) {
		assertRange(frame, payload, 8, 'i64');
		return dv.getBigInt64(payload, true);
	}
	if (limbCount === 0) {
		return 0n;
	}
	assertRange(frame, payload, limbCount * 8, 'bigint limbs');
	let acc = 0n;
	for (let i = limbCount - 1; i >= 0; i -= 1) {
		acc = (acc << 64n) | dv.getBigUint64(payload + i * 8, true);
	}
	return subtype === 2 ? -acc : acc;
}

function readFieldAt(frame: KbpFrameView, baseOffset: number, field: StructFieldDescriptor, ctx: DecodeContext): unknown {
	const dv = frame.dv;
	const pos = baseOffset + field.offset;
	switch (field.type.kind) {
		case 'bool':
			assertRange(frame, pos, 1, `struct field ${field.name}`);
			return dv.getUint8(pos) !== 0;
		case 'i32':
			assertRange(frame, pos, 4, `struct field ${field.name}`);
			return dv.getInt32(pos, true);
		case 'u32':
			assertRange(frame, pos, 4, `struct field ${field.name}`);
			return dv.getUint32(pos, true);
		case 'f64':
			assertRange(frame, pos, 8, `struct field ${field.name}`);
			return dv.getFloat64(pos, true);
		case 'i64':
			assertRange(frame, pos, 8, `struct field ${field.name}`);
			return dv.getBigInt64(pos, true);
		case 'timestamp':
			assertRange(frame, pos, 8, `struct field ${field.name}`);
			return new Date(Number(dv.getBigInt64(pos, true)));
		case 'slot':
			return decodeKbpSlot(frame, pos, ctx);
		case 'structRef': {
			assertRange(frame, pos, 4, `struct field ${field.name}`);
			const refOff = dv.getUint32(pos, true);
			return refOff === 0 ? null : decodeStruct(frame, field.type.schemaId, refOff, ctx);
		}
	}
}

function readStructField(backing: StructInstanceBacking, field: StructFieldDescriptor): unknown {
	return readFieldAt(backing.frame, backing.offset, field, backing.ctx);
}

function isMemoizedField(kind: StructFieldType['kind']): boolean {
	return kind === 'slot' || kind === 'timestamp' || kind === 'structRef';
}

function buildStructProto(schema: StructSchema): object {
	const proto: Record<PropertyKey, unknown> = {};
	Object.defineProperty(proto, DETACH_STRUCT_SYMBOL, {
		enumerable: false,
		configurable: true,
		value(this: object, retiredBuffers: ReadonlySet<ArrayBuffer>): Record<string, unknown> | null {
			return detachKbpStruct(this, retiredBuffers);
		},
	});
	for (const field of schema.fields) {
		const memoize = isMemoizedField(field.type.kind);
		Object.defineProperty(proto, field.name, {
			enumerable: true,
			configurable: true,
			get(this: Record<symbol, StructInstanceBacking>): unknown {
				const backing = this[STRUCT_BACKING] as StructInstanceBacking;
				if (memoize) {
					if (field.name in backing.cache) {
						return backing.cache[field.name];
					}
					const val = readStructField(backing, field);
					backing.cache[field.name] = val;
					return val;
				}
				return readStructField(backing, field);
			},
		});
	}
	return proto;
}

export function registerStructSchema(schema: StructSchema): void {
	structSchemas.set(schema.schemaId, schema);
	structProtos.set(schema.schemaId, buildStructProto(schema));
}

export function getStructSchema(schemaId: number): StructSchema | undefined {
	return structSchemas.get(schemaId);
}

export function registerEnumSchema(schema: EnumSchema): void {
	enumSchemas.set(schema.schemaId, schema);
}

export function getEnumSchema(schemaId: number): EnumSchema | undefined {
	return enumSchemas.get(schemaId);
}

function manifestTypeToFieldType(ty: ManifestType): StructFieldType {
	if (typeof ty === 'string') {
		switch (ty.toLowerCase()) {
			case 'bool':
				return { kind: 'bool' };
			case 'i32':
				return { kind: 'i32' };
			case 'u32':
				return { kind: 'u32' };
			case 'f64':
				return { kind: 'f64' };
			case 'i64':
				return { kind: 'i64' };
			case 'timestamp':
				return { kind: 'timestamp' };
			default:
				return { kind: 'slot' };
		}
	}
	if (typeof ty === 'object') {
		const rec = ty as Record<string, unknown>;
		const directStructId = typeof rec.struct === 'number' ? rec.struct : typeof rec.Struct === 'number' ? rec.Struct : undefined;
		if (directStructId !== undefined) {
			return { kind: 'structRef', schemaId: directStructId };
		}
		if (rec.kind === 'struct' || rec.kind === 'structRef') {
			const sid = typeof rec.schema_id === 'number' ? rec.schema_id : typeof rec.schemaId === 'number' ? rec.schemaId : undefined;
			if (sid !== undefined) {
				return { kind: 'structRef', schemaId: sid };
			}
		}
		const optInner = rec.kind === 'option' ? rec.inner : (rec.option ?? rec.Option);
		if (optInner !== undefined) {
			const inner = manifestTypeToFieldType(optInner as ManifestType);
			return inner.kind === 'structRef' ? inner : { kind: 'slot' };
		}
		if (typeof rec.kind === 'string') {
			return manifestTypeToFieldType(rec.kind as ManifestType);
		}
	}
	return { kind: 'slot' };
}

function mapManifestFields(fields: readonly ManifestStructField[]): StructFieldDescriptor[] {
	return fields.map((field) => ({ name: field.name, offset: field.offset, type: manifestTypeToFieldType(field.ty) }));
}

export function registerManifestSchemas(structs?: readonly ManifestStructSchema[], enums?: readonly ManifestEnumSchema[]): void {
	if (structs !== undefined) {
		for (const s of structs) {
			registerStructSchema({ schemaId: s.schema_id, byteSize: s.byte_size, fields: mapManifestFields(s.fields) });
		}
	}
	if (enums !== undefined) {
		for (const e of enums) {
			const variants: EnumVariantDescriptor[] = e.variants.map((v) => {
				const tag = v.tag_value ?? (typeof v.tag === 'string' ? v.tag : (v.name ?? String(v.tag ?? '')));
				if (v.fields !== undefined && v.fields.length > 0) {
					return { tag, payloadKind: 'fields', byteSize: v.byte_size ?? 0, fields: mapManifestFields(v.fields) };
				}
				if (v.payload !== undefined && v.payload !== null) {
					const payloadField = manifestTypeToFieldType(v.payload);
					if (payloadField.kind === 'structRef') {
						return { tag, payloadKind: 'struct', payloadSchemaId: payloadField.schemaId };
					}
					return { tag, payloadKind: 'slot' };
				}
				return { tag, payloadKind: 'none' };
			});
			registerEnumSchema({ schemaId: e.schema_id, tagField: e.tag_field ?? 'kind', variants });
		}
	}
}

export function decodeStruct(frame: KbpFrameView, schemaId: number, offset: number, ctx?: DecodeContext): object | null {
	if (offset === 0) {
		return null;
	}
	const decodeCtx = ctx ?? getFrameDecodeContext(frame);
	let frameMap = structCache.get(frame);
	if (frameMap === undefined) {
		frameMap = new Map<number, object>();
		structCache.set(frame, frameMap);
	}
	const key = schemaId * 0x100000000 + offset;
	const cached = frameMap.get(key);
	if (cached !== undefined) {
		return cached;
	}
	const schema = structSchemas.get(schemaId);
	const proto = structProtos.get(schemaId);
	if (schema === undefined || proto === undefined) {
		throw new Error(`Unregistered KBP struct schemaId ${schemaId}`);
	}
	assertRange(frame, offset, schema.byteSize, `struct ${schemaId}`);
	const instance = Object.create(proto) as Record<symbol, StructInstanceBacking>;
	Object.defineProperty(instance, STRUCT_BACKING, { value: { frame, offset, schema, ctx: decodeCtx, cache: Object.create(null) as Record<string, unknown> }, enumerable: false });
	frameMap.set(key, instance);
	return instance;
}

function createSignalRef(signalId: number, fallbackFrame: KbpFrameView): KbpSignalRef {
	const read = (): unknown => {
		const rt = getKelvaRuntime();
		if (rt !== undefined && typeof rt.readSignal === 'function') {
			return rt.readSignal(signalId);
		}
		if (fallbackFrame.signalOff !== 0 && signalId >>> 16 === fallbackFrame.frameId) {
			return decodeKbpSlot(fallbackFrame, fallbackFrame.signalOff + 8 + (signalId & 0xffff) * 16);
		}
		return undefined;
	};
	const rawSub = (listener: () => void): (() => void) => {
		let rt = getKelvaRuntime();
		if (rt !== undefined && typeof rt.onSignalChange !== 'function') {
			(globalThis as { __KELVA_KBP__?: (r?: KelvaRuntime) => KelvaRuntime | undefined }).__KELVA_KBP__?.(rt);
			rt = getKelvaRuntime();
		}
		if (rt !== undefined && typeof rt.onSignalChange === 'function') {
			return rt.onSignalChange(signalId, listener);
		}
		return () => {};
	};
	return {
		[SIGNAL_KEY]: true,
		[SIGNAL_REF_SYMBOL]: true,
		id: signalId,
		get value(): unknown {
			(globalThis as { __KELVA__?: { _ts?: (id: number, r: () => unknown, sub?: (listener: () => void) => () => void) => void } }).__KELVA__?._ts?.(signalId, read, rawSub);
			return read();
		},
		set value(next: unknown) {
			const rt = getKelvaRuntime();
			if (rt !== undefined && typeof rt.writeSignal === 'function') {
				rt.writeSignal(signalId, next);
			}
		},
		peek: read,
		subscribe(listener: (value: unknown) => void): () => void {
			return rawSub(() => {
				listener(read());
			});
		},
	} as unknown as KbpSignalRef;
}

function decodeServerHandle(frame: KbpFrameView, subtype: number, handleIdx: number): DecodedServerHandle {
	const handleOff = frame.dv.getUint32(40, true);
	if (handleOff === 0) {
		throw new Error('KBP frame has no HandleTable');
	}
	assertRange(frame, handleOff, 8, 'HandleTable header');
	const handleCount = frame.dv.getUint32(handleOff, true);
	if (handleIdx >= handleCount) {
		throw new RangeError(`KBP HandleTable index ${handleIdx} out of bounds (count=${handleCount})`);
	}
	const dirOff = handleOff + 8 + handleIdx * 8;
	assertRange(frame, dirOff, 8, 'HandleTable entry');
	const blobRelOff = frame.dv.getUint32(dirOff, true);
	const blobLen = frame.dv.getUint32(dirOff + 4, true);
	const blobStart = handleOff + blobRelOff;
	assertRange(frame, blobStart, blobLen, 'HandleTable blob');
	const bytes = frame.bytes.subarray(blobStart, blobStart + blobLen);
	const mode: 1 | 2 = subtype === 2 ? 2 : 1;
	if (mode === 2 && blobLen >= 8) {
		const originNodeId = frame.dv.getUint32(blobStart + 4, true);
		return { [SERVER_HANDLE_SYMBOL]: true, mode, bytes, originNodeId } as unknown as DecodedServerHandle;
	}
	return { [SERVER_HANDLE_SYMBOL]: true, mode, bytes } as unknown as DecodedServerHandle;
}

export function decodeKbpSlot(frame: KbpFrameView, slotOff: number, ctx?: DecodeContext): unknown {
	const decodeCtx = ctx ?? getFrameDecodeContext(frame);
	const depth = (decodeCtx.depth ?? 0) + 1;
	if (depth > MAX_DECODE_DEPTH) {
		throw new RangeError(`KBP decode depth exceeded maximum (${MAX_DECODE_DEPTH})`);
	}
	const childCtx: DecodeContext = { objects: decodeCtx.objects, depth };
	assertRange(frame, slotOff, 8, 'slot');
	const dv = frame.dv;
	const tag = dv.getUint8(slotOff);
	const subtype = dv.getUint8(slotOff + 1);
	const meta = dv.getUint16(slotOff + 2, true);
	const payload = dv.getUint32(slotOff + 4, true);

	switch (tag) {
		case 0x00:
			return subtype === 0 ? null : undefined;
		case 0x01:
			return payload !== 0;
		case 0x02:
			return subtype === 0 ? payload | 0 : payload >>> 0;
		case 0x03:
			assertRange(frame, payload, 8, 'f64');
			return dv.getFloat64(payload, true);
		case 0x04:
			return readBigInt(frame, subtype, meta, payload);
		case 0x05:
			assertRange(frame, payload, 8, 'timestamp');
			return new Date(Number(dv.getBigInt64(payload, true)));
		case 0x06:
			return readUtf8Str(frame, meta, payload);
		case 0x07: {
			assertRange(frame, payload, 4, 'bytes length');
			const len = dv.getUint32(payload, true);
			assertRange(frame, payload + 4, len, 'bytes data');
			return frame.bytes.subarray(payload + 4, payload + 4 + len);
		}
		case 0x08: {
			assertRange(frame, payload, 8, 'array header');
			const len = dv.getUint32(payload, true);
			const itemsOff = payload + 8;
			const elemSize = meta > 0 ? meta : 1;
			assertRange(frame, itemsOff, len * elemSize, 'array items');
			if (meta === 1) {
				return frame.bytes.subarray(itemsOff, itemsOff + len);
			}
			const readArray = <T>(readItem: (i: number) => T): T[] => {
				const arr: T[] = new Array<T>(len);
				for (let i = 0; i < len; i += 1) {
					arr[i] = readItem(i);
				}
				return arr;
			};
			if (meta === 8) {
				if (subtype === 1) {
					return readArray((i) => dv.getFloat64(itemsOff + i * 8, true));
				}
				if (subtype === 2) {
					return readArray((i) => dv.getBigInt64(itemsOff + i * 8, true));
				}
				return readArray((i) => decodeKbpSlot(frame, itemsOff + i * 8, childCtx));
			}
			if (meta === 2) {
				return readArray((i) => (subtype === 1 ? dv.getInt16(itemsOff + i * 2, true) : dv.getUint16(itemsOff + i * 2, true)));
			}
			if (meta === 4) {
				return readArray((i) => (subtype === 1 ? dv.getUint32(itemsOff + i * 4, true) : dv.getInt32(itemsOff + i * 4, true)));
			}
			return readArray((i) => frame.bytes.subarray(itemsOff + i * meta, itemsOff + (i + 1) * meta));
		}
		case 0x09: {
			assertRange(frame, payload, 8, 'map header');
			const len = dv.getUint32(payload, true);
			const entriesOff = payload + 8;
			assertRange(frame, entriesOff, len * 16, 'map entries');
			const map = new Map<unknown, unknown>();
			for (let i = 0; i < len; i += 1) {
				const keyOff = entriesOff + i * 16;
				map.set(decodeKbpSlot(frame, keyOff, childCtx), decodeKbpSlot(frame, keyOff + 8, childCtx));
			}
			return map;
		}
		case 0x0a: {
			assertRange(frame, payload, 8, 'set header');
			const len = dv.getUint32(payload, true);
			const itemsOff = payload + 8;
			assertRange(frame, itemsOff, len * 8, 'set items');
			const set = new Set<unknown>();
			for (let i = 0; i < len; i += 1) {
				set.add(decodeKbpSlot(frame, itemsOff + i * 8, childCtx));
			}
			return set;
		}
		case 0x0b:
			return decodeStruct(frame, meta, payload, childCtx);
		case 0x0c: {
			const schema = enumSchemas.get(meta);
			if (schema === undefined) {
				throw new Error(`Unregistered KBP enum schemaId ${meta}`);
			}
			const variant = schema.variants[subtype];
			const tagField = schema.tagField ?? 'kind';
			if (variant === undefined) {
				throw new RangeError(`Unknown KBP enum variant index ${subtype} for schemaId ${meta}`);
			}
			if (payload === 0 || variant.payloadKind === 'none') {
				return { [tagField]: variant.tag };
			}
			if (variant.fields !== undefined && variant.fields.length > 0) {
				if (variant.byteSize !== undefined && variant.byteSize > 0) {
					assertRange(frame, payload, variant.byteSize, `enum ${meta} variant ${variant.tag}`);
				}
				const obj: Record<string, unknown> = { [tagField]: variant.tag };
				for (const field of variant.fields) {
					obj[field.name] = readFieldAt(frame, payload, field, childCtx);
				}
				return obj;
			}
			if (variant.payloadKind === 'struct' && variant.payloadSchemaId !== undefined) {
				const payloadObj = decodeStruct(frame, variant.payloadSchemaId, payload, childCtx);
				if (payloadObj !== null) {
					return Object.defineProperty(Object.create(payloadObj) as Record<string, unknown>, tagField, { value: variant.tag, enumerable: true });
				}
				return { [tagField]: variant.tag };
			}
			return { [tagField]: variant.tag, value: decodeKbpSlot(frame, payload, childCtx) };
		}
		case 0x0d:
			throw new Error('KBP GraphPtr slots are not supported in KBP v1');
		case 0x0e:
			return createSignalRef(payload, frame);
		case 0x0f:
			return decodeServerHandle(frame, subtype, payload);
		default:
			throw new Error(`Unknown KBP slot tag: 0x${tag.toString(16)}`);
	}
}

export function decodeKbpSignal(frame: KbpFrameView, localSigId: number): unknown {
	if (frame.signalOff === 0) {
		return undefined;
	}
	assertRange(frame, frame.signalOff, 8, 'SignalTable header');
	const count = frame.dv.getUint32(frame.signalOff, true);
	if (localSigId < 0 || localSigId >= count) {
		return undefined;
	}
	return decodeKbpSlot(frame, frame.signalOff + 8 + localSigId * 16);
}

export function installKbpDecoder(runtime?: KelvaRuntime): void {
	const rt = runtime ?? getKelvaRuntime();
	if (rt !== undefined) {
		const decoder = (frame: KbpFrameView, slotOff: number) => decodeKbpSlot(frame, slotOff);
		if (typeof rt.onDecodeSlot === 'function') {
			rt.onDecodeSlot(decoder);
		} else {
			rt._e = decoder;
		}
	}
}
