export type { KbpFrameHeader } from './runtime';

export { KBP_HEADER_LEN, KBP_MAGIC, KBP_WIRE_VERSION, parseKbpFrameView, readKbpHeader, validateKbpHeader } from './runtime';

export const KELVA_STREAM_CHUNK = { HtmlShell: 0x01, KbpFrame: 0x02, AsyncHtmlSwap: 0x03, RpcValue: 0x04, BoundaryError: 0x05, StreamEnd: 0xff } as const;

export type KelvaStreamChunkKind = (typeof KELVA_STREAM_CHUNK)[keyof typeof KELVA_STREAM_CHUNK];

export interface KelvaStreamChunk {
	readonly kind: number;
	readonly flags: number;
	readonly frameId: number;
	readonly payload: Uint8Array<ArrayBuffer>;
}

export type KelvaStreamAction = 'cancel' | undefined;

export interface KelvaStreamHandlers {
	onChunk?(chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onHtmlShell?(html: string, chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onKbpFrame?(frameBytes: Uint8Array<ArrayBuffer>, chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onAsyncHtmlSwap?(frameId: number, html: string, chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onRpcValue?(frameBytes: Uint8Array<ArrayBuffer>, chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onBoundaryError?(frameId: number, message: string, chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
	onStreamEnd?(chunk: KelvaStreamChunk): KelvaStreamAction | Promise<KelvaStreamAction> | void | Promise<void>;
}

export interface KelvaStreamResult {
	readonly ended: boolean;
	readonly cancelled: boolean;
	readonly trailingBytes: number;
}

const utf8 = new TextDecoder();
const MAX_STREAM_CHUNK_BYTES = 16 * 1024 * 1024;
const MAX_STREAM_STASH_BYTES = 32 * 1024 * 1024;

async function dispatchChunk(chunk: KelvaStreamChunk, handlers: KelvaStreamHandlers): Promise<KelvaStreamAction> {
	const genericAction = await handlers.onChunk?.(chunk);
	if (genericAction === 'cancel') {
		return 'cancel';
	}
	switch (chunk.kind) {
		case KELVA_STREAM_CHUNK.HtmlShell:
			return (await handlers.onHtmlShell?.(utf8.decode(chunk.payload), chunk)) ?? undefined;
		case KELVA_STREAM_CHUNK.KbpFrame:
			return (await handlers.onKbpFrame?.(chunk.payload, chunk)) ?? undefined;
		case KELVA_STREAM_CHUNK.AsyncHtmlSwap:
			return (await handlers.onAsyncHtmlSwap?.(chunk.frameId, utf8.decode(chunk.payload), chunk)) ?? undefined;
		case KELVA_STREAM_CHUNK.RpcValue:
			return (await handlers.onRpcValue?.(chunk.payload, chunk)) ?? undefined;
		case KELVA_STREAM_CHUNK.BoundaryError:
			return (await handlers.onBoundaryError?.(chunk.frameId, utf8.decode(chunk.payload), chunk)) ?? undefined;
		case KELVA_STREAM_CHUNK.StreamEnd:
			return (await handlers.onStreamEnd?.(chunk)) ?? undefined;
		default:
			return undefined;
	}
}

export function decodeKelvaStreamBuffer(raw: Uint8Array): { readonly chunks: KelvaStreamChunk[]; readonly ended: boolean } {
	const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
	const chunks: KelvaStreamChunk[] = [];
	let pos = 0;
	let ended = false;

	while (pos + 8 <= raw.byteLength) {
		const kind = dv.getUint8(pos);
		const flags = dv.getUint8(pos + 1);
		const frameId = dv.getUint16(pos + 2, true);
		const payloadLen = dv.getUint32(pos + 4, true);
		if (payloadLen > MAX_STREAM_CHUNK_BYTES) {
			throw new RangeError(`Kelva stream chunk payload exceeded maximum size (${MAX_STREAM_CHUNK_BYTES} bytes)`);
		}
		const pad = (8 - (payloadLen & 7)) & 7;
		const totalLen = 8 + payloadLen + pad;
		if (pos + totalLen > raw.byteLength) {
			throw new Error('Truncated Kelva stream chunk');
		}
		const payload = raw.slice(pos + 8, pos + 8 + payloadLen);
		pos += totalLen;
		chunks.push({ kind, flags, frameId, payload });
		if (kind === KELVA_STREAM_CHUNK.StreamEnd) {
			ended = true;
			break;
		}
	}

	return { chunks, ended };
}

export async function parseKelvaStream(stream: ReadableStream<Uint8Array>, handlers: KelvaStreamHandlers, signal?: AbortSignal): Promise<KelvaStreamResult> {
	const reader = stream.getReader();
	let stash = new Uint8Array(0);
	let stashLen = 0;
	let ended = false;
	let cancelled = false;

	const onAbort = (): void => {
		cancelled = true;
		void reader.cancel().catch(() => {});
	};

	if (signal !== undefined) {
		if (signal.aborted) {
			await reader.cancel().catch(() => {});
			reader.releaseLock();
			return { ended: false, cancelled: true, trailingBytes: 0 };
		}
		signal.addEventListener('abort', onAbort, { once: true });
	}

	function appendBytes(chunk: Uint8Array): void {
		if (chunk.byteLength === 0) {
			return;
		}
		const needed = stashLen + chunk.byteLength;
		if (needed > MAX_STREAM_STASH_BYTES) {
			throw new RangeError(`Kelva stream buffer exceeded maximum size (${MAX_STREAM_STASH_BYTES} bytes)`);
		}
		if (needed > stash.byteLength) {
			const nextCap = Math.min(MAX_STREAM_STASH_BYTES, Math.max(4096, stash.byteLength * 2, needed));
			const next = new Uint8Array(nextCap);
			if (stashLen > 0) {
				next.set(stash.subarray(0, stashLen));
			}
			stash = next;
		}
		stash.set(chunk, stashLen);
		stashLen = needed;
	}

	try {
		while (!cancelled) {
			const { done, value } = await reader.read();
			if (done) {
				break;
			}
			if (value !== undefined) {
				appendBytes(value);
			}

			let pos = 0;
			const dv = new DataView(stash.buffer, stash.byteOffset, stashLen);
			while (!cancelled && pos + 8 <= stashLen) {
				const kind = dv.getUint8(pos);
				const flags = dv.getUint8(pos + 1);
				const frameId = dv.getUint16(pos + 2, true);
				const payloadLen = dv.getUint32(pos + 4, true);
				if (payloadLen > MAX_STREAM_CHUNK_BYTES) {
					throw new RangeError(`Kelva stream chunk payload exceeded maximum size (${MAX_STREAM_CHUNK_BYTES} bytes)`);
				}
				const pad = (8 - (payloadLen & 7)) & 7;
				const totalLen = 8 + payloadLen + pad;
				if (pos + totalLen > stashLen) {
					break;
				}
				const payload = stash.slice(pos + 8, pos + 8 + payloadLen);
				pos += totalLen;

				const action = await dispatchChunk({ kind, flags, frameId, payload }, handlers);
				if (kind === KELVA_STREAM_CHUNK.StreamEnd) {
					ended = true;
				}
				if (action === 'cancel') {
					cancelled = true;
					await reader.cancel().catch(() => {});
					break;
				}
			}

			if (pos > 0) {
				const remaining = stashLen - pos;
				if (remaining > 0) {
					stash.copyWithin(0, pos, stashLen);
				}
				stashLen = remaining;
			}
		}
	} finally {
		signal?.removeEventListener('abort', onAbort);
		reader.releaseLock();
	}

	return { ended, cancelled, trailingBytes: stashLen };
}
