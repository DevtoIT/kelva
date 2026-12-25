import type { KelvaRuntime } from '@kelva/core/loader';
import type { KelvaStreamAction, KelvaStreamChunk, KelvaStreamChunkKind, KelvaStreamHandlers, KelvaStreamResult } from '@kelva/core/stream';

import { installNavExt, getKelvaRuntime as readKelvaRuntime } from '@kelva/core/lifecycle';
import { KELVA_STREAM_CHUNK, parseKelvaStream, validateKbpHeader } from '@kelva/core/stream';

import type { StreamHeadMeta } from './head';
import type { RouterLocation, RouterTransport, RouterTransportContext, RouterTransportResult } from './types';

import { applyStreamHead, escapeAttrSelectorValue, preloadStreamStylesheets } from './head';
import { runWithViewTransition } from './transition';
import { joinBase, normalizeBase } from './url';

let fallbackTrustedHtml: ((html: string) => string) | null = null;

function toTrustedHtml(html: string): string {
	const g = globalThis as unknown as {
		__KELVA__?: { _tt?: (s: string) => string };
		trustedTypes?: { createPolicy(name: string, rules: { createHTML(s: string): string }): { createHTML(s: string): string } };
	};
	if (g.__KELVA__?._tt) {
		return g.__KELVA__._tt(html);
	}
	if (fallbackTrustedHtml === null) {
		const policy = g.trustedTypes?.createPolicy('kelva', { createHTML: (s) => s });
		fallbackTrustedHtml = policy ? (s) => policy.createHTML(s) : (s) => s;
	}
	return fallbackTrustedHtml(html);
}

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
	const rawTtl = headers.get('x-kelva-cache-ttl');
	if (rawTtl !== null && rawTtl.length > 0) {
		const secs = Number.parseInt(rawTtl.trim(), 10);
		if (!Number.isNaN(secs) && secs > 0) {
			return secs * 1000;
		}
	}
	const cc = headers.get('cache-control');
	if (cc !== null && cc.length > 0) {
		if (/(?:^|,\s*)(?:no-store|no-cache)(?:$|,|\s)/i.test(cc)) {
			return 0;
		}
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
	try {
		const parsed: unknown = JSON.parse(raw);
		if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
			return parsed as StreamHeadMeta;
		}
	} catch {
		try {
			const parsed: unknown = JSON.parse(decodeURIComponent(raw));
			if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
				return parsed as StreamHeadMeta;
			}
		} catch {
			return null;
		}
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
						runtime?.disposeMountsIn?.(container, false);
						if (options?.onHtmlShell !== undefined) {
							options.onHtmlShell(container, cached.html);
						} else {
							container.innerHTML = toTrustedHtml(cached.html);
						}
						syncContainerLayoutAttrs(container, cached.swapDepth, cached.layoutChain);
						const resetDepth = cached.swapDepth ?? 0;
						resetRuntimeFrames(runtime, resetDepth, cached.frames[0]);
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

			if (context.signal.aborted) {
				void response.body?.cancel().catch(() => {});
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
						void response.body?.cancel().catch(() => {});
						return { kind: 'redirect', to: response.url, replace: true };
					}
				}
			}

			const effectiveUrl = redirectedFinalUrl ?? url;

			if (response.headers.get('x-kelva-skew') === '1') {
				void response.body?.cancel().catch(() => {});
				return { kind: 'fallback', reason: 'build_hash_mismatch', url: effectiveUrl };
			}

			if (!response.ok) {
				void response.body?.cancel().catch(() => {});
				return { kind: 'fallback', reason: 'http_error', url: effectiveUrl };
			}

			const contentType = response.headers.get('content-type') ?? '';
			if (!contentType.includes('application/x-kelva-stream') || response.body === null) {
				void response.body?.cancel().catch(() => {});
				return { kind: 'fallback', reason: 'unsupported', url: effectiveUrl };
			}

			const incomingLayout = response.headers.get('x-kelva-layout')?.trim() ?? '';
			const swapDepth = parseSwapDepthHeader(response.headers.get('x-kelva-swap-depth'));
			const swapTarget = resolveSwapContainer(swapDepth, currentLayouts, incomingLayout, options?.target);
			if ('fallback' in swapTarget) {
				void response.body.cancel().catch(() => {});
				return { kind: 'fallback', reason: swapTarget.fallback, url: effectiveUrl };
			}

			const targetContainer = swapTarget.container;
			const resetDepth = swapDepth ?? 0;
			const incomingTitle = decodeTitleHeader(response.headers.get('x-kelva-title'));
			const incomingHeadMeta = parseHeadHeader(response.headers.get('x-kelva-head'));
			const incomingEvents = response.headers.get('x-kelva-events');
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
				for (const slotEl of container.querySelectorAll('[data-kv-slot]')) {
					const rawId = slotEl.getAttribute('data-kv-slot');
					const slotId = rawId !== null ? Number.parseInt(rawId, 10) : Number.NaN;
					if (!Number.isNaN(slotId) && !resolvedSlots.has(slotId)) {
						pending.add(slotId);
					}
				}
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

			const reportBoundaryError = (frameId: number, message: string, payload: Uint8Array<ArrayBuffer>, slotEl: Element | null): void => {
				if (options?.onBoundaryError !== undefined) {
					options.onBoundaryError(frameId, message, payload, slotEl);
				} else {
					renderDefaultBoundaryError(slotEl, message, runtime);
				}
			};

			const failPendingSlots = (message: string): void => {
				if (shellContainer === null) {
					return;
				}
				for (const slotEl of shellContainer.querySelectorAll('[data-kv-slot]')) {
					const rawId = slotEl.getAttribute('data-kv-slot');
					const slotId = rawId !== null ? Number.parseInt(rawId, 10) : Number.NaN;
					if (Number.isNaN(slotId) || resolvedSlots.has(slotId)) {
						continue;
					}
					resolvedSlots.add(slotId);
					reportBoundaryError(slotId, message, new Uint8Array(0), slotEl);
				}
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
								runtime?.disposeMountsIn?.(targetContainer, false);
								if (options?.onHtmlShell !== undefined) {
									options.onHtmlShell(targetContainer, html);
								} else {
									targetContainer.innerHTML = toTrustedHtml(html);
								}
								syncContainerLayoutAttrs(targetContainer, swapDepth, incomingLayout);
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
							if (runtime !== undefined) {
								runtime.swapAsyncSlot(frameId, html);
							} else {
								const slot = querySlotElement(frameId);
								if (slot !== null) {
									slot.innerHTML = toTrustedHtml(html);
								}
							}
							markSlotResolved(frameId);
							return undefined;
						},
						onBoundaryError(frameId, message, chunk) {
							hasAsyncSlot = true;
							reportBoundaryError(frameId, message, chunk.payload, querySlotElement(frameId));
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
