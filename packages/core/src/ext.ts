export type { KbpComponentScopeView, KbpFrameView, KbpLexicalScopeView, KbpScopeView, KelvaRuntime } from './loader';
export type { ComponentScope } from './scope';
export type { ReadonlySignalProxy, SignalIO, SignalProxy, SignalReader } from './ssr/chunk-helpers';
export type { CompactionStats, MemoryCompactor, MemoryCompactorOptions } from './ssr/compactor';
export type {
	DecodeContext,
	DecodedServerHandle,
	EnumSchema,
	EnumVariantDescriptor,
	KbpSignalRef,
	ManifestEnumSchema,
	ManifestEnumVariant,
	ManifestStructField,
	ManifestStructSchema,
	ManifestType,
	StructFieldDescriptor,
	StructFieldType,
	StructSchema,
} from './ssr/kbp';
export type { ChunkPrefetcher, ChunkPrefetcherOptions, PrefetchPriority } from './ssr/prefetch';
export type { EncodedKvrq, RpcAction, RpcActionMeta, RpcCallOptions, TypedRpcArg, TypedRpcArgKind } from './ssr/rpc';
export type { KelvaStreamAction, KelvaStreamChunk, KelvaStreamChunkKind, KelvaStreamHandlers, KelvaStreamResult } from './ssr/stream';
export type { KeyedKey, KeyedListBlock, StructuralBlockFn, StructuralReconcileHelpers } from './ssr/structural';
export type { Component, KelvaElement, KelvaNode } from './types';

export { mount, renderInto } from './render';
export { activateScope, addScopeCleanup, createScope, disposeScope, getCurrentScope, runWithScope } from './scope';
export { decodeB85 } from './ssr/b85';
export { createEffectHook, createReadonlySignal, createSignalProxy, createStoreProxy, ensureKbpRuntime } from './ssr/chunk-helpers';
export { compactRuntimeMemory, createMemoryCompactor, DEFAULT_COMPACT_THRESHOLD } from './ssr/compactor';
export { ensureMountScope, resolveMountLocal, resolveRef } from './ssr/dom-helpers';
export {
	decodeKbpSignal,
	decodeKbpSlot,
	decodeStruct,
	getEnumSchema,
	getStructSchema,
	installKbpDecoder,
	isKbpSignalRef,
	isServerHandle,
	parseKbpFrame,
	registerEnumSchema,
	registerManifestSchemas,
	registerStructSchema,
	SERVER_HANDLE_SYMBOL,
	SIGNAL_REF_SYMBOL,
} from './ssr/kbp';
export { installNavExt } from './ssr/lifecycle';
export { getSpeculativePrefetcher, initChunkPrefetcher, installSpeculativePrefetch } from './ssr/prefetch';
export { callRpc, encodeKvrq, KelvaSkewError, rpcEnum, rpcF64, rpcI32, rpcI64, rpcStruct, rpcU32 } from './ssr/rpc';
export { decodeKelvaStreamBuffer, KELVA_STREAM_CHUNK, parseKelvaStream } from './ssr/stream';
export { findStructuralAnchor, installStructuralReconciler, reconcileBlock, reconcileKeyedList } from './ssr/structural';

import type { KelvaRuntime } from './loader';
import type { MemoryCompactor } from './ssr/compactor';

import { installNavExt } from './ssr/lifecycle';
import { getKelvaRuntime } from './ssr/runtime';

interface KelvaExtGlobal {
	__KELVA_EXT__?: (runtime?: KelvaRuntime) => MemoryCompactor | null;
}

export function installSsrExt(runtime?: KelvaRuntime): MemoryCompactor | null {
	const candidate = runtime ?? getKelvaRuntime();
	if (candidate === undefined || typeof candidate.pushFrame !== 'function') {
		(globalThis as KelvaExtGlobal).__KELVA_EXT__ = installSsrExt;
		return null;
	}
	return installNavExt(candidate);
}
