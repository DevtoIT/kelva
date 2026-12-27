import type { KelvaRuntime } from '@kelva/core/loader';
import type { KelvaStreamAction, KelvaStreamChunk, KelvaStreamChunkKind, KelvaStreamHandlers, KelvaStreamResult } from '@kelva/core/stream';

import { toTrustedHtml } from '@kelva/core/internal';
import { installNavExt, getKelvaRuntime as readKelvaRuntime } from '@kelva/core/lifecycle';
import { KELVA_STREAM_CHUNK, parseKelvaStream, validateKbpHeader } from '@kelva/core/stream';

import type { StreamHeadMeta } from './head';
import type { RouterLocation, RouterTransport, RouterTransportContext, RouterTransportResult } from './types';

import { applyStreamHead, escapeAttrSelectorValue, preloadStreamStylesheets } from './head';
import { runWithViewTransition } from './transition';
import { joinBase, normalizeBase } from './url';

export type { KelvaStreamAction, KelvaStreamChunk, KelvaStreamChunkKind, KelvaStreamHandlers, KelvaStreamResult, StreamHeadMeta };
export { KELVA_STREAM_CHUNK, parseKelvaStream };

export interface CachedStreamEntry {
	readonly html: string;
	readonly frames: readonly Uint8Array<ArrayBuffer>[];
	readonly title: string | null;
	readonly headMeta: StreamHeadMeta | null;
	readonly swapDepth: number | null;
	readonly layoutChain: string;
	readonly parentLayoutPrefix: string;
	readonly events: string | null;
	readonly buildHash: number;
	readonly expiresAt: number;
}

export interface RevalidatedStreamConsumer {
	onChunk(chunk: KelvaStreamChunk): void | Promise<void>;
	finish(): Promise<void>;
}

export interface StreamTransportOptions {
	readonly target?: Element | string | (() => Element | null);
	readonly base?: string;
	readonly headers?: Readonly<Record<string, string>>;
	readonly fetch?: typeof fetch;
	readonly onHtmlShell?: (container: Element, html: string) => void;
	readonly onBoundaryError?: (frameId: number, message: string, payload: Uint8Array<ArrayBuffer>, slotEl: Element | null) => void;
	readonly getCachedStream?: (url: string, currentLayouts: string) => CachedStreamEntry | null;
	readonly onCacheableStream?: (url: string, entry: CachedStreamEntry) => void;
	readonly onNavCommit?: (container: Element, layoutChain: string, slotsSettled?: Promise<void>) => void;
	readonly viewTransition?: boolean;
	readonly isCancelled?: () => boolean;
}

function getKelvaRuntime(): KelvaRuntime | undefined {
	const g = readKelvaRuntime();
	if (g !== undefined) {
		installNavExt(g);
		return g;
	}
	return undefined;
}

function resolveTargetContainer(target: StreamTransportOptions['target']): Element | null {
	if (typeof document === 'undefined') {
		return null;
	}
	if (typeof target === 'function') {
		return target();
	}
	if (typeof target === 'string') {
		return document.querySelector(target);
	}
	if (target !== undefined) {
		return target;
	}
	return document.querySelector('[data-kv-view]') ?? document.getElementById('app') ?? document.querySelector('main') ?? document.body;
}

export function readCurrentLayoutChain(target?: StreamTransportOptions['target']): string {
	if (typeof document === 'undefined') {
		return '';
	}
	const slots = document.querySelectorAll('[data-kv-slot-depth]');
	if (slots.length > 0) {
		const ordered: Array<{ readonly depth: number; readonly id: string }> = [];
		for (const el of slots) {
			const rawDepth = el.getAttribute('data-kv-slot-depth');
			const depth = rawDepth !== null ? Number.parseInt(rawDepth, 10) : Number.NaN;
			const id = el.getAttribute('data-kv-layout-id')?.trim() ?? '';
			if (!Number.isNaN(depth) && id.length > 0) {
				ordered.push({ depth, id });
			}
		}
		if (ordered.length > 0) {
			ordered.sort((a, b) => a.depth - b.depth);
			return ordered.map((item) => item.id).join(',');
		}
	}
	return resolveTargetContainer(target)?.getAttribute('data-kv-layout')?.trim() ?? '';
}

export function layoutPrefixAtDepth(layoutChain: string, depth: number): string {
	if (depth <= 0 || layoutChain.length === 0) {
		return '';
	}
	const parts = layoutChain
		.split(',')
		.map((part) => part.trim())
		.filter((part) => part.length > 0);
	return parts.slice(0, depth).join(',');
}

export function parseCacheTtlMs(headers: Headers): number {
	if (headers.has('set-cookie')) {
		return 0;
	}
	const cc = headers.get('cache-control');
	if (cc !== null && cc.length > 0 && /(?:^|,\s*)(?:no-store|no-cache)(?:$|,|\s|=)/i.test(cc)) {
		return 0;
	}
	const rawTtl = headers.get('x-kelva-cache-ttl');
	if (rawTtl !== null && rawTtl.length > 0) {
		const secs = Number.parseInt(rawTtl.trim(), 10);
		if (!Number.isNaN(secs) && secs > 0) {
			return secs * 1000;
		}
	}
	if (cc !== null && cc.length > 0) {
		const match = /(?:^|,\s*)max-age=(\d+)/i.exec(cc);
		if (match?.[1] !== undefined) {
			const secs = Number.parseInt(match[1], 10);
			if (!Number.isNaN(secs) && secs > 0) {
				return secs * 1000;
			}
		}
	}
	return 0;
}

function resolveSwapContainer(
	swapDepth: number | null,
	currentLayout: string,
	incomingLayout: string,
	target: StreamTransportOptions['target'],
): { readonly container: Element } | { readonly fallback: 'layout_mismatch' | 'unsupported' } {
	if (typeof document === 'undefined') {
		return { fallback: 'unsupported' };
	}
	if (swapDepth !== null) {
		if (swapDepth <= 0) {
			return { fallback: 'layout_mismatch' };
		}
		const slot = document.querySelector(`[data-kv-slot-depth="${swapDepth}"]`);
		if (slot !== null) {
			return { container: slot };
		}
		if (currentLayout === incomingLayout) {
			const leaf = resolveTargetContainer(target);
			if (leaf !== null) {
				return { container: leaf };
			}
		}
		return { fallback: 'layout_mismatch' };
	}
	const container = resolveTargetContainer(target);
	if (container === null) {
		return { fallback: 'unsupported' };
	}
	if (currentLayout !== incomingLayout) {
		return { fallback: 'layout_mismatch' };
	}
	return { container };
}

function decodeTitleHeader(raw: string | null): string | null {
	if (raw === null || raw.length === 0) {
		return null;
	}
	try {
		return decodeURIComponent(raw);
	} catch {
		return raw;
	}
}

function parseHeadHeader(raw: string | null): StreamHeadMeta | null {
	if (raw === null || raw.length === 0) {
		return null;
	}
	for (const candidate of [raw, null]) {
		try {
			const text = candidate ?? decodeURIComponent(raw);
			const parsed: unknown = JSON.parse(text);
			if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
				return parsed as StreamHeadMeta;
			}
		} catch {}
	}
	return null;
}

function parseSwapDepthHeader(raw: string | null): number | null {
	if (raw === null || raw.length === 0) {
		return null;
	}
	const parsed = Number.parseInt(raw.trim(), 10);
	return Number.isNaN(parsed) ? null : parsed;
}

function isAbortError(err: unknown, signal: AbortSignal): boolean {
	if (signal.aborted) {
		return true;
	}
	return err instanceof DOMException && err.name === 'AbortError';
}

function querySlotElement(frameId: number): Element | null {
	if (typeof document === 'undefined') {
		return null;
	}
	const escaped = escapeAttrSelectorValue(String(frameId));
	return document.querySelector(`[data-kv-slot="${escaped}"]`);
}

function renderDefaultBoundaryError(slotEl: Element | null, message: string, runtime: KelvaRuntime | undefined): void {
	if (typeof document === 'undefined' || slotEl === null) {
		return;
	}
	runtime?.disposeMountsIn?.(slotEl, false);
	const box = document.createElement('div');
	box.setAttribute('data-kv-error', '');
	box.setAttribute('role', 'alert');
	box.textContent = message.length > 0 ? message : 'Failed to load section';
	slotEl.replaceChildren(box);
}

function syncContainerLayoutAttrs(container: Element, swapDepth: number | null, incomingLayout: string): void {
	if (incomingLayout.length === 0) {
		return;
	}
	if (container.hasAttribute('data-kv-layout')) {
		container.setAttribute('data-kv-layout', incomingLayout);
	}
	if (swapDepth !== null && container.hasAttribute('data-kv-layout-id')) {
		const parts = incomingLayout
			.split(',')
			.map((part) => part.trim())
			.filter((part) => part.length > 0);
		const layoutAtDepth = swapDepth > 0 ? parts[swapDepth - 1] : undefined;
		if (layoutAtDepth !== undefined) {
			container.setAttribute('data-kv-layout-id', layoutAtDepth);
		} else {
			container.removeAttribute('data-kv-layout-id');
		}
	}
}

function resetRuntimeFrames(runtime: KelvaRuntime | undefined, resetDepth: number, firstFrame?: Uint8Array<ArrayBuffer>): void {
	if (runtime === undefined) {
		return;
	}
	if (typeof runtime.resetFramesFrom === 'function') {
		runtime.resetFramesFrom(resetDepth);
		if (firstFrame !== undefined) {
			runtime.pushFrame(firstFrame);
		}
	} else {
		runtime.resetForSoftNav(firstFrame);
	}
}

const streamTextDecoder = new TextDecoder();

function applyHtmlShellToContainer(
	container: Element,
	html: string,
	swapDepth: number | null,
	incomingLayout: string,
	runtime: KelvaRuntime | undefined,
	options: StreamTransportOptions | undefined,
): void {
	runtime?.disposeMountsIn?.(container, false);
	if (options?.onHtmlShell !== undefined) {
		options.onHtmlShell(container, html);
	} else {
		container.innerHTML = toTrustedHtml(html);
	}
	syncContainerLayoutAttrs(container, swapDepth, incomingLayout);
}

function applyAsyncSlotSwap(frameId: number, html: string, runtime: KelvaRuntime | undefined): void {
	if (runtime !== undefined) {
		runtime.swapAsyncSlot(frameId, html);
	} else {
		const slot = querySlotElement(frameId);
		if (slot !== null) {
			slot.innerHTML = toTrustedHtml(html);
		}
	}
}

function reportStreamBoundaryError(
	frameId: number,
	message: string,
	payload: Uint8Array<ArrayBuffer>,
	slotEl: Element | null,
	runtime: KelvaRuntime | undefined,
	options: StreamTransportOptions | undefined,
): void {
	if (options?.onBoundaryError !== undefined) {
		options.onBoundaryError(frameId, message, payload, slotEl);
	} else {
		renderDefaultBoundaryError(slotEl, message, runtime);
	}
}

function forEachUnresolvedSlot(container: Element, resolvedSlots: ReadonlySet<number>, visit: (slotId: number, slotEl: Element) => void): void {
	for (const slotEl of container.querySelectorAll('[data-kv-slot]')) {
		const rawId = slotEl.getAttribute('data-kv-slot');
		const slotId = rawId !== null ? Number.parseInt(rawId, 10) : Number.NaN;
		if (!Number.isNaN(slotId) && !resolvedSlots.has(slotId)) {
			visit(slotId, slotEl);
		}
	}
}

interface ParsedStreamHeaders {
	readonly incomingLayout: string;
	readonly swapDepth: number | null;
	readonly incomingTitle: string | null;
	readonly incomingHeadMeta: StreamHeadMeta | null;
	readonly incomingEvents: string | null;
}

function parseStreamHeaders(headers: Headers): ParsedStreamHeaders {
	return {
		incomingLayout: headers.get('x-kelva-layout')?.trim() ?? '',
		swapDepth: parseSwapDepthHeader(headers.get('x-kelva-swap-depth')),
		incomingTitle: decodeTitleHeader(headers.get('x-kelva-title')),
		incomingHeadMeta: parseHeadHeader(headers.get('x-kelva-head')),
		incomingEvents: headers.get('x-kelva-events'),
	};
}

export function createRevalidatedStreamApplier(headers: Headers, options?: StreamTransportOptions): RevalidatedStreamConsumer | null {
	if (headers.get('x-kelva-skew') === '1') {
		return null;
	}
	const currentLayouts = readCurrentLayoutChain(options?.target);
	const { incomingLayout, swapDepth, incomingTitle, incomingHeadMeta, incomingEvents } = parseStreamHeaders(headers);
	const swapTarget = resolveSwapContainer(swapDepth, currentLayouts, incomingLayout, options?.target);
	if ('fallback' in swapTarget) {
		return null;
	}

	const runtime = getKelvaRuntime();
	const targetContainer = swapTarget.container;
	const resetDepth = swapDepth ?? 0;
	const stylesheetsReady = preloadStreamStylesheets(incomingHeadMeta);

	if (incomingEvents !== null && incomingEvents.length > 0) {
		runtime?.registerEvents?.(incomingEvents);
	}

	let buildHashMismatch = false;
	let malformedFrame = false;
	let shellContainer: Element | null = null;
	let shellFramesReset = false;
	let shellFrameInstalled = false;
	let shellMountsActivated = false;
	let finalized = false;

	const isCancelled = (): boolean => options?.isCancelled?.() === true;

	const commitShell = (): void => {
		if (shellContainer === null || shellMountsActivated || isCancelled()) {
			return;
		}
		applyStreamHead(incomingHeadMeta, incomingTitle);
		runtime?.activateMounts(shellContainer);
		shellMountsActivated = true;
		options?.onNavCommit?.(shellContainer, incomingLayout);
	};

	const finalizeStream = (): void => {
		if (finalized || isCancelled()) {
			return;
		}
		finalized = true;
		if (buildHashMismatch || malformedFrame) {
			if ((buildHashMismatch || (malformedFrame && shellContainer !== null)) && typeof window !== 'undefined') {
				window.location.reload();
			}
			return;
		}
		if (shellContainer !== null && !shellMountsActivated) {
			if (!shellFramesReset) {
				shellFramesReset = true;
				resetRuntimeFrames(runtime, resetDepth);
			}
			commitShell();
		}
	};

	const processChunk = async (chunk: KelvaStreamChunk): Promise<void> => {
		if (buildHashMismatch || malformedFrame || isCancelled()) {
			return;
		}
		switch (chunk.kind) {
			case KELVA_STREAM_CHUNK.HtmlShell: {
				const html = streamTextDecoder.decode(chunk.payload);
				await stylesheetsReady;
				if (isCancelled()) {
					return;
				}
				await runWithViewTransition(options?.viewTransition === true, () => {
					if (!isCancelled()) {
						applyHtmlShellToContainer(targetContainer, html, swapDepth, incomingLayout, runtime, options);
					}
				});
				if (isCancelled()) {
					return;
				}
				shellContainer = targetContainer;
				if (shellFrameInstalled) {
					commitShell();
				}
				break;
			}
			case KELVA_STREAM_CHUNK.KbpFrame: {
				const header = validateKbpHeader(chunk.payload);
				if (header === null) {
					malformedFrame = true;
					return;
				}
				if (runtime !== undefined && runtime.buildHash !== 0 && header.buildHash !== runtime.buildHash) {
					buildHashMismatch = true;
					return;
				}
				if (!shellFramesReset) {
					shellFramesReset = true;
					resetRuntimeFrames(runtime, resetDepth, chunk.payload);
					shellFrameInstalled = true;
					commitShell();
				} else {
					runtime?.pushFrame(chunk.payload);
				}
				break;
			}
			case KELVA_STREAM_CHUNK.AsyncHtmlSwap:
				applyAsyncSlotSwap(chunk.frameId, streamTextDecoder.decode(chunk.payload), runtime);
				break;
			case KELVA_STREAM_CHUNK.BoundaryError:
				reportStreamBoundaryError(chunk.frameId, streamTextDecoder.decode(chunk.payload), chunk.payload, querySlotElement(chunk.frameId), runtime, options);
				break;
			case KELVA_STREAM_CHUNK.StreamEnd:
				finalizeStream();
				break;
			default:
				break;
		}
	};

	let queue: Promise<void> = Promise.resolve();

	return {
		onChunk(chunk: KelvaStreamChunk): Promise<void> {
			queue = queue.then(() => processChunk(chunk));
			return queue;
		},
		async finish(): Promise<void> {
			await queue;
			finalizeStream();
		},
	};
}

export function createStreamTransport(options?: StreamTransportOptions): RouterTransport {
	const normalizedBase = options?.base !== undefined ? normalizeBase(options.base) : '';

	function buildUrl(location: RouterLocation): string {
		return normalizedBase === '' ? location.href : joinBase(location.href, normalizedBase);
	}

	return {
		name: 'kelva-stream',
		async navigate(context: RouterTransportContext): Promise<RouterTransportResult> {
			if (context.signal.aborted) {
				return { kind: 'abort' };
			}

			const url = buildUrl(context.to);
			const currentLayouts = readCurrentLayoutChain(options?.target);
			const runtime = getKelvaRuntime();

			const cached = options?.getCachedStream?.(url, currentLayouts) ?? null;
			if (cached !== null) {
				const resolvedTarget = resolveSwapContainer(cached.swapDepth, currentLayouts, cached.layoutChain, options?.target);
				if ('container' in resolvedTarget) {
					const container = resolvedTarget.container;
					await preloadStreamStylesheets(cached.headMeta);
					if (context.signal.aborted) {
						return { kind: 'abort' };
					}
					if (cached.events !== null && cached.events.length > 0) {
						runtime?.registerEvents?.(cached.events);
					}
					await runWithViewTransition(options?.viewTransition === true, () => {
						applyHtmlShellToContainer(container, cached.html, cached.swapDepth, cached.layoutChain, runtime, options);
						resetRuntimeFrames(runtime, cached.swapDepth ?? 0, cached.frames[0]);
						for (let i = 1; i < cached.frames.length; i += 1) {
							const frame = cached.frames[i];
							if (frame !== undefined) {
								runtime?.pushFrame(frame);
							}
						}
						applyStreamHead(cached.headMeta, cached.title);
						runtime?.activateMounts(container);
						options?.onNavCommit?.(container, cached.layoutChain);
					});
					return { kind: 'handled' };
				}
			}

			const fetchFn = options?.fetch ?? globalThis.fetch;
			const reqHeaders: Record<string, string> = { ...options?.headers, 'x-kelva-stream': '1' };
			if (currentLayouts.length > 0) {
				reqHeaders['x-kelva-layouts'] = currentLayouts;
			}

			let response: Response;
			try {
				response = await fetchFn(url, { method: 'GET', headers: reqHeaders, signal: context.signal });
			} catch (err: unknown) {
				if (isAbortError(err, context.signal)) {
					return { kind: 'abort' };
				}
				return { kind: 'fallback', reason: 'network_error', url };
			}

			const cancelBody = (): void => {
				void response.body?.cancel().catch(() => {});
			};

			if (context.signal.aborted) {
				cancelBody();
				return { kind: 'abort' };
			}

			let redirectedFinalUrl: string | undefined;
			let cacheUrl = url;
			if (response.redirected && response.url.length > 0) {
				let changedUrl = response.url !== url;
				let sameOrigin = true;
				let resolvedHref = response.url;
				if (typeof window !== 'undefined') {
					try {
						const resolvedFinal = new URL(response.url, window.location.href);
						const resolvedInitial = new URL(url, window.location.href);
						changedUrl = resolvedFinal.href !== resolvedInitial.href;
						sameOrigin = resolvedFinal.origin === window.location.origin;
						resolvedHref = `${resolvedFinal.pathname}${resolvedFinal.search}${resolvedFinal.hash}`;
					} catch {
						sameOrigin = false;
					}
				}
				if (changedUrl) {
					const redirectContentType = response.headers.get('content-type') ?? '';
					if (sameOrigin && response.ok && redirectContentType.includes('application/x-kelva-stream') && response.body !== null) {
						redirectedFinalUrl = response.url;
						cacheUrl = resolvedHref;
					} else {
						cancelBody();
						return { kind: 'redirect', to: response.url, replace: true };
					}
				}
			}

			const effectiveUrl = redirectedFinalUrl ?? url;
			const contentType = response.headers.get('content-type') ?? '';
			const fallbackReason =
				response.headers.get('x-kelva-skew') === '1'
					? 'build_hash_mismatch'
					: !response.ok
						? 'http_error'
						: !contentType.includes('application/x-kelva-stream') || response.body === null
							? 'unsupported'
							: null;
			if (fallbackReason !== null) {
				cancelBody();
				return { kind: 'fallback', reason: fallbackReason, url: effectiveUrl };
			}

			const { incomingLayout, swapDepth, incomingTitle, incomingHeadMeta, incomingEvents } = parseStreamHeaders(response.headers);
			const swapTarget = resolveSwapContainer(swapDepth, currentLayouts, incomingLayout, options?.target);
			if ('fallback' in swapTarget) {
				cancelBody();
				return { kind: 'fallback', reason: swapTarget.fallback, url: effectiveUrl };
			}

			const targetContainer = swapTarget.container;
			const resetDepth = swapDepth ?? 0;
			const cacheTtlMs = parseCacheTtlMs(response.headers);
			const stylesheetsReady = preloadStreamStylesheets(incomingHeadMeta);

			let buildHashMismatch = false;
			let malformedFrame = false;
			let hasAsyncSlot = false;
			let shellContainer: Element | null = null;
			let shellFramesReset = false;
			let shellFrameInstalled = false;
			let shellMountsActivated = false;
			let capturedHtml: string | null = null;
			let capturedBuildHash = 0;
			const capturedFrames: Uint8Array<ArrayBuffer>[] = [];
			const resolvedSlots = new Set<number>();
			let pendingSlotIds: Set<number> | null = null;
			let resolveSlotsSettled: (() => void) | null = null;

			const settlePendingSlots = (): void => {
				if (resolveSlotsSettled !== null) {
					const finish = resolveSlotsSettled;
					resolveSlotsSettled = null;
					pendingSlotIds = null;
					finish();
				}
			};

			const markSlotResolved = (frameId: number): void => {
				resolvedSlots.add(frameId);
				if (pendingSlotIds !== null) {
					pendingSlotIds.delete(frameId);
					if (pendingSlotIds.size === 0) {
						settlePendingSlots();
					}
				}
			};

			const createSlotsSettledPromise = (container: Element): Promise<void> | undefined => {
				const pending = new Set<number>();
				forEachUnresolvedSlot(container, resolvedSlots, (slotId) => {
					pending.add(slotId);
				});
				if (pending.size === 0) {
					return undefined;
				}
				pendingSlotIds = pending;
				return new Promise<void>((resolveSlots) => {
					resolveSlotsSettled = resolveSlots;
				});
			};

			if (incomingEvents !== null && incomingEvents.length > 0) {
				runtime?.registerEvents?.(incomingEvents);
			}

			const failPendingSlots = (message: string): void => {
				if (shellContainer === null) {
					return;
				}
				forEachUnresolvedSlot(shellContainer, resolvedSlots, (slotId, slotEl) => {
					resolvedSlots.add(slotId);
					reportStreamBoundaryError(slotId, message, new Uint8Array(0), slotEl, runtime, options);
				});
			};

			return await new Promise<RouterTransportResult>((resolve) => {
				let settled = false;
				const settle = (result: RouterTransportResult): void => {
					if (!settled) {
						settled = true;
						resolve(result);
					}
				};

				const tryCommitShell = (): void => {
					if (shellContainer !== null && shellFrameInstalled && !shellMountsActivated) {
						applyStreamHead(incomingHeadMeta, incomingTitle);
						runtime?.activateMounts(shellContainer);
						shellMountsActivated = true;
						const slotsSettled = createSlotsSettledPromise(shellContainer);
						options?.onNavCommit?.(shellContainer, incomingLayout, slotsSettled);
						settle(redirectedFinalUrl !== undefined ? { kind: 'handled', finalUrl: redirectedFinalUrl } : { kind: 'handled' });
					}
				};

				void parseKelvaStream(
					response.body as ReadableStream<Uint8Array>,
					{
						onChunk() {
							return context.signal.aborted ? 'cancel' : undefined;
						},
						async onHtmlShell(html) {
							await stylesheetsReady;
							if (context.signal.aborted) {
								return 'cancel';
							}
							await runWithViewTransition(options?.viewTransition === true, () => {
								applyHtmlShellToContainer(targetContainer, html, swapDepth, incomingLayout, runtime, options);
							});
							if (context.signal.aborted) {
								return 'cancel';
							}
							if (cacheTtlMs > 0) {
								capturedHtml = html;
							}
							shellContainer = targetContainer;
							tryCommitShell();
							return undefined;
						},
						onKbpFrame(frameBytes) {
							const header = validateKbpHeader(frameBytes);
							if (header === null) {
								malformedFrame = true;
								return 'cancel';
							}
							const incomingHash = header.buildHash;
							if (runtime !== undefined && runtime.buildHash !== 0 && incomingHash !== runtime.buildHash) {
								buildHashMismatch = true;
								return 'cancel';
							}
							if (capturedBuildHash === 0) {
								capturedBuildHash = incomingHash;
							}
							if (cacheTtlMs > 0) {
								capturedFrames.push(new Uint8Array(frameBytes));
							}
							if (!shellFramesReset) {
								shellFramesReset = true;
								resetRuntimeFrames(runtime, resetDepth, frameBytes);
								shellFrameInstalled = true;
								tryCommitShell();
							} else {
								runtime?.pushFrame(frameBytes);
							}
							return undefined;
						},
						onAsyncHtmlSwap(frameId, html) {
							hasAsyncSlot = true;
							applyAsyncSlotSwap(frameId, html, runtime);
							markSlotResolved(frameId);
							return undefined;
						},
						onBoundaryError(frameId, message, chunk) {
							hasAsyncSlot = true;
							reportStreamBoundaryError(frameId, message, chunk.payload, querySlotElement(frameId), runtime, options);
							markSlotResolved(frameId);
							return undefined;
						},
						onStreamEnd() {
							if (shellContainer !== null && !shellMountsActivated) {
								if (!shellFramesReset) {
									shellFramesReset = true;
									resetRuntimeFrames(runtime, resetDepth);
								}
								applyStreamHead(incomingHeadMeta, incomingTitle);
								runtime?.activateMounts(shellContainer);
								shellMountsActivated = true;
								options?.onNavCommit?.(shellContainer, incomingLayout);
							}
							settlePendingSlots();
							if (cacheTtlMs > 0 && !malformedFrame && !buildHashMismatch && !hasAsyncSlot && capturedHtml !== null && options?.onCacheableStream !== undefined) {
								options.onCacheableStream(cacheUrl, {
									html: capturedHtml,
									frames: capturedFrames,
									title: incomingTitle,
									headMeta: incomingHeadMeta,
									swapDepth,
									layoutChain: incomingLayout,
									parentLayoutPrefix: swapDepth !== null ? layoutPrefixAtDepth(incomingLayout, swapDepth) : incomingLayout,
									events: incomingEvents,
									buildHash: capturedBuildHash || runtime?.buildHash || 0,
									expiresAt: Date.now() + cacheTtlMs,
								});
							}
						},
					},
					context.signal,
				).then(
					(streamResult) => {
						if (settled) {
							if (!context.signal.aborted && (malformedFrame || !streamResult.ended)) {
								failPendingSlots('Stream ended before section finished loading');
							}
							settlePendingSlots();
							return;
						}
						settlePendingSlots();
						if (context.signal.aborted) {
							settle({ kind: 'abort' });
						} else if (buildHashMismatch) {
							settle({ kind: 'fallback', reason: 'build_hash_mismatch', url: effectiveUrl });
						} else if (malformedFrame || !streamResult.ended) {
							settle({ kind: 'fallback', reason: 'network_error', url: effectiveUrl });
						} else {
							settle(redirectedFinalUrl !== undefined ? { kind: 'handled', finalUrl: redirectedFinalUrl } : { kind: 'handled' });
						}
					},
					(err: unknown) => {
						if (settled) {
							if (!isAbortError(err, context.signal)) {
								failPendingSlots('Network error while loading section');
							}
							settlePendingSlots();
							return;
						}
						settlePendingSlots();
						if (isAbortError(err, context.signal)) {
							settle({ kind: 'abort' });
						} else {
							settle({ kind: 'fallback', reason: 'network_error', url: effectiveUrl });
						}
					},
				);
			});
		},
	};
}
