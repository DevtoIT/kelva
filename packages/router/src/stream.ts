import type { ChunkPrefetcher } from '@kelva/core/prefetch';

import { isConstrainedNetwork } from '@kelva/core/internal';
import { getKelvaRuntime, installNavExt, scheduleIdle } from '@kelva/core/lifecycle';

import type { CachedStreamEntry, KelvaStreamChunk, RevalidatedStreamConsumer } from './stream-transport';
import type { RouterLocation } from './types';

import { createScrollHistory, readHistoryScrollKey, scrollToHashOrTop } from './scroll';
import { createRevalidatedStreamApplier, createStreamTransport, layoutPrefixAtDepth, readCurrentLayoutChain } from './stream-transport';
import { isLinkActive, isModifiedClick, normalizePathname } from './url';

export interface StreamNavigationOptions {
	readonly target?: string;
	readonly linkSelector?: string;
	readonly activeClassDefault?: string;
	readonly prefetch?: boolean;
	readonly viewTransition?: boolean;
}

export interface RefreshViewOptions {
	readonly target?: string;
}

interface PrefetchedStreamEntry {
	readonly promise: Promise<Response | null>;
	readonly layouts: string;
	readonly expiresAt: number;
}

const DEFAULT_TARGET = '[data-kv-view]';
const DEFAULT_LINK_SELECTOR = 'a[data-kv-link="1"]';
const DEFAULT_ACTIVE_CLASS = '';
const PREFETCH_TTL_MS = 15_000;
const HOVER_DWELL_MS = 65;
const MAX_CONCURRENT_PREFETCH = 2;
const MAX_PREFETCH_CACHE = 6;
const MAX_LRU_ENTRIES = 20;
const MAX_STREAM_REDIRECTS = 10;
const SCROLL_RESTORE_FALLBACK_MS = 500;

interface KelvaRuntimeNavHooks {
	_nav?: (url: string) => void | Promise<void>;
	_refreshNav?: () => void | Promise<void>;
	_applyRevalidatedStream?: (headers: Headers) => RevalidatedStreamConsumer | null;
	_invalidateStreamCache?: () => void;
}

interface KelvaNavGlobal {
	__KELVA__?: KelvaRuntimeNavHooks;
	__KELVA_NAV_REFRESH__?: () => Promise<void>;
	__KELVA_PREFETCH__?: ChunkPrefetcher;
}

let activeRefreshController: AbortController | null = null;

function toLocation(url: URL): RouterLocation {
	return { pathname: url.pathname, search: url.search, hash: url.hash, href: `${url.pathname}${url.search}${url.hash}` };
}

function splitClasses(raw: string): string[] {
	return raw
		.trim()
		.split(/\s+/)
		.filter((cls) => cls.length > 0);
}

function cancelResponseBody(res: Response | null): void {
	if (res !== null && !res.bodyUsed) {
		void res.body?.cancel().catch(() => {});
	}
}

function updateActiveLinks(pathname: string, linkSelector: string, activeClassDefault: string): void {
	const current = normalizePathname(pathname);
	for (const link of document.querySelectorAll<HTMLAnchorElement>(linkSelector)) {
		let targetPath: string;
		try {
			const url = new URL(link.href, window.location.origin);
			if (url.origin !== window.location.origin) {
				continue;
			}
			targetPath = normalizePathname(url.pathname);
		} catch {
			continue;
		}
		const exactAttr = link.getAttribute('data-kv-exact');
		const exact = exactAttr === '' || exactAttr === '1' || exactAttr === 'true';
		const active = isLinkActive(current, targetPath, exact);
		const rawClasses = link.getAttribute('data-kv-active-class');
		const classes = splitClasses(rawClasses !== null && rawClasses.trim().length > 0 ? rawClasses : activeClassDefault);
		for (const cls of classes) {
			link.classList.toggle(cls, active);
		}
		if (active) {
			link.setAttribute('aria-current', 'page');
		} else {
			link.removeAttribute('aria-current');
		}
	}
}

function parseHttpUrl(raw: string, base: string): URL | null {
	try {
		const url = new URL(raw, base);
		return url.protocol === 'http:' || url.protocol === 'https:' ? url : null;
	} catch {
		return null;
	}
}

function resolveSameOriginLinkUrl(link: HTMLAnchorElement): URL | null {
	if (link.target !== '' && link.target !== '_self') {
		return null;
	}
	if (link.hasAttribute('download')) {
		return null;
	}
	try {
		const url = new URL(link.href, window.location.origin);
		return url.origin === window.location.origin ? url : null;
	} catch {
		return null;
	}
}

function getLinkPrefetchMode(link: HTMLAnchorElement): 'hover' | 'visible' | 'none' {
	const raw = link.getAttribute('data-kv-prefetch');
	if (raw === 'none' || raw === 'visible' || raw === 'hover') {
		return raw;
	}
	return 'hover';
}

export async function refreshCurrentView(options?: RefreshViewOptions): Promise<void> {
	if (typeof window === 'undefined' || typeof document === 'undefined') {
		return;
	}
	if (options?.target === undefined) {
		const navRefresh = (globalThis as KelvaNavGlobal).__KELVA_NAV_REFRESH__;
		if (typeof navRefresh === 'function') {
			await navRefresh();
			return;
		}
	}
	const scrollX = window.scrollX;
	const scrollY = window.scrollY;
	const target = options?.target ?? DEFAULT_TARGET;
	const loc = toLocation(new URL(window.location.href));

	activeRefreshController?.abort();
	const controller = new AbortController();
	activeRefreshController = controller;

	const transport = createStreamTransport({ target });
	const result = await transport.navigate({ to: loc, from: loc, replace: true, state: null, signal: controller.signal });

	if (activeRefreshController === controller) {
		activeRefreshController = null;
	}
	if (controller.signal.aborted || result.kind === 'abort') {
		return;
	}
	if (result.kind === 'fallback') {
		window.location.reload();
		return;
	}
	window.scrollTo(scrollX, scrollY);
}

export function installStreamNavigation(options?: StreamNavigationOptions): () => void {
	if (typeof window === 'undefined' || typeof document === 'undefined') {
		return () => {};
	}

	const target = options?.target ?? DEFAULT_TARGET;
	const linkSelector = options?.linkSelector ?? DEFAULT_LINK_SELECTOR;
	const activeClassDefault = options?.activeClassDefault ?? DEFAULT_ACTIVE_CLASS;
	const enablePrefetch = options?.prefetch !== false;

	let disposed = false;
	let domReadyListener: (() => void) | null = null;

	installNavExt(getKelvaRuntime());

	let chunkPrefetcher: ChunkPrefetcher | null = null;
	let ownsPrefetcher = false;
	let prefetcherPromise: Promise<ChunkPrefetcher | null> | null = null;
	let prefetchLoadListener: (() => void) | null = null;
	let cancelIdlePrefetchLoad: (() => void) | null = null;

	function ensureChunkPrefetcher(): Promise<ChunkPrefetcher | null> {
		if (!enablePrefetch || disposed) {
			return Promise.resolve(null);
		}
		if (chunkPrefetcher !== null) {
			return Promise.resolve(chunkPrefetcher);
		}
		const existing = (globalThis as KelvaNavGlobal).__KELVA_PREFETCH__;
		if (existing !== undefined) {
			chunkPrefetcher = existing;
			ownsPrefetcher = false;
			return Promise.resolve(existing);
		}
		if (prefetcherPromise === null) {
			prefetcherPromise = import('@kelva/core/prefetch')
				.then(({ getSpeculativePrefetcher, installSpeculativePrefetch }) => {
					if (disposed) {
						return null;
					}
					const preExisting = getSpeculativePrefetcher();
					const instance = preExisting ?? installSpeculativePrefetch();
					chunkPrefetcher = instance;
					ownsPrefetcher = preExisting === undefined;
					return instance;
				})
				.catch(() => null);
		}
		return prefetcherPromise;
	}

	function prefetchRouteChunks(pathname: string): void {
		if (!enablePrefetch || disposed) {
			return;
		}
		if (chunkPrefetcher !== null) {
			chunkPrefetcher.prefetchRoute(pathname, 3);
			return;
		}
		void ensureChunkPrefetcher().then((prefetcher) => {
			if (!disposed && prefetcher !== null) {
				prefetcher.prefetchRoute(pathname, 3);
			}
		});
	}

	if (enablePrefetch) {
		const queueIdlePrefetchLoad = (): void => {
			if (disposed) {
				return;
			}
			cancelIdlePrefetchLoad = scheduleIdle(
				() => {
					cancelIdlePrefetchLoad = null;
					void ensureChunkPrefetcher();
				},
				{ timeout: 2000, fallbackDelay: 250 },
			);
		};
		const schedulePrefetchLoad = (): void => {
			if (disposed) {
				return;
			}
			const fontsReady = document.fonts?.ready;
			if (fontsReady !== undefined) {
				void fontsReady.then(queueIdlePrefetchLoad, queueIdlePrefetchLoad);
			} else {
				queueIdlePrefetchLoad();
			}
		};
		if (document.readyState !== 'complete') {
			prefetchLoadListener = () => {
				prefetchLoadListener = null;
				schedulePrefetchLoad();
			};
			window.addEventListener('load', prefetchLoadListener, { once: true });
		} else {
			schedulePrefetchLoad();
		}
	}

	const lruCache = new Map<string, CachedStreamEntry>();
	const streamPrefetchCache = new Map<string, PrefetchedStreamEntry>();
	const prefetchQueue: Array<{ readonly href: string; readonly layouts: string }> = [];
	const queuedHrefs = new Set<string>();
	let activePrefetches = 0;

	const scrollHistory = createScrollHistory();
	scrollHistory.init(window.location.href);
	const onScroll = (): void => {
		if (!disposed) {
			scrollHistory.onScroll();
		}
	};

	function lruKeyFor(href: string): string {
		const buildHash = getKelvaRuntime()?.buildHash ?? 0;
		return `${href}\0${buildHash}`;
	}

	function getCachedStream(href: string, currentLayouts: string): CachedStreamEntry | null {
		const key = lruKeyFor(href);
		const entry = lruCache.get(key);
		if (entry === undefined) {
			return null;
		}
		const now = Date.now();
		if (entry.expiresAt <= now) {
			lruCache.delete(key);
			return null;
		}
		const runtimeHash = getKelvaRuntime()?.buildHash ?? 0;
		if (runtimeHash !== 0 && entry.buildHash !== 0 && entry.buildHash !== runtimeHash) {
			lruCache.delete(key);
			return null;
		}
		const layoutMatches = entry.swapDepth !== null ? layoutPrefixAtDepth(currentLayouts, entry.swapDepth) === entry.parentLayoutPrefix : currentLayouts === entry.layoutChain;
		if (!layoutMatches) {
			return null;
		}
		lruCache.delete(key);
		lruCache.set(key, entry);
		return entry;
	}

	function putCachedStream(href: string, entry: CachedStreamEntry): void {
		const key = `${href}\0${entry.buildHash}`;
		lruCache.delete(key);
		if (lruCache.size >= MAX_LRU_ENTRIES) {
			const oldest = lruCache.keys().next().value;
			if (oldest !== undefined) {
				lruCache.delete(oldest);
			}
		}
		lruCache.set(key, entry);
	}

	function cancelPrefetchedEntry(entry: PrefetchedStreamEntry): void {
		void entry.promise.then(cancelResponseBody);
	}

	function pruneExpiredPrefetches(now: number): void {
		for (const [key, entry] of streamPrefetchCache) {
			if (entry.expiresAt <= now) {
				streamPrefetchCache.delete(key);
				cancelPrefetchedEntry(entry);
			}
		}
	}

	function startPrefetchFetch(href: string, layouts: string): void {
		activePrefetches += 1;
		const headers: Record<string, string> = { 'x-kelva-stream': '1', 'x-kelva-prefetch': '1' };
		if (layouts.length > 0) {
			headers['x-kelva-layouts'] = layouts;
		}
		const now = Date.now();
		if (streamPrefetchCache.size >= MAX_PREFETCH_CACHE) {
			const oldestKey = streamPrefetchCache.keys().next().value;
			if (oldestKey !== undefined) {
				const oldest = streamPrefetchCache.get(oldestKey);
				streamPrefetchCache.delete(oldestKey);
				if (oldest !== undefined) {
					cancelPrefetchedEntry(oldest);
				}
			}
		}
		const promise = globalThis
			.fetch(href, { method: 'GET', headers })
			.then((res) => {
				const contentType = res.headers.get('content-type') ?? '';
				const rawSwapDepth = res.headers.get('x-kelva-swap-depth');
				const swapDepth = rawSwapDepth !== null ? Number.parseInt(rawSwapDepth, 10) : null;
				const incomingLayout = res.headers.get('x-kelva-layout')?.trim() ?? '';
				const isLayoutMismatch = swapDepth !== null ? Number.isNaN(swapDepth) || swapDepth <= 0 : incomingLayout !== layouts;
				if (!res.ok || res.headers.get('x-kelva-skew') === '1' || !contentType.includes('application/x-kelva-stream') || res.body === null || isLayoutMismatch) {
					cancelResponseBody(res);
					streamPrefetchCache.delete(href);
					return null;
				}
				return res;
			})
			.catch(() => {
				streamPrefetchCache.delete(href);
				return null;
			})
			.finally(() => {
				activePrefetches = Math.max(0, activePrefetches - 1);
				drainPrefetchQueue();
			});
		streamPrefetchCache.set(href, { promise, layouts, expiresAt: now + PREFETCH_TTL_MS });
	}

	function drainPrefetchQueue(): void {
		if (disposed || !enablePrefetch || isConstrainedNetwork()) {
			prefetchQueue.length = 0;
			queuedHrefs.clear();
			return;
		}
		while (activePrefetches < MAX_CONCURRENT_PREFETCH && prefetchQueue.length > 0) {
			const next = prefetchQueue.shift();
			if (next === undefined) {
				break;
			}
			queuedHrefs.delete(next.href);
			const now = Date.now();
			const existing = streamPrefetchCache.get(next.href);
			if (existing !== undefined && existing.expiresAt > now) {
				continue;
			}
			startPrefetchFetch(next.href, next.layouts);
		}
	}

	function prefetchRouteStream(href: string): void {
		if (!enablePrefetch || disposed || isConstrainedNetwork()) {
			return;
		}
		const layouts = readCurrentLayoutChain(target);
		if (getCachedStream(href, layouts) !== null) {
			return;
		}
		const now = Date.now();
		pruneExpiredPrefetches(now);
		const existing = streamPrefetchCache.get(href);
		if (existing !== undefined && existing.expiresAt > now && existing.layouts === layouts) {
			return;
		}
		if (queuedHrefs.has(href)) {
			return;
		}
		if (activePrefetches < MAX_CONCURRENT_PREFETCH) {
			startPrefetchFetch(href, layouts);
			return;
		}
		if (prefetchQueue.length >= MAX_PREFETCH_CACHE) {
			const dropped = prefetchQueue.shift();
			if (dropped !== undefined) {
				queuedHrefs.delete(dropped.href);
			}
		}
		queuedHrefs.add(href);
		prefetchQueue.push({ href, layouts });
	}

	const fetchWithPrefetch: typeof fetch = async (input, init) => {
		if (enablePrefetch && typeof input === 'string') {
			const cached = streamPrefetchCache.get(input);
			if (cached !== undefined) {
				streamPrefetchCache.delete(input);
				const currentLayouts = readCurrentLayoutChain(target);
				if (cached.expiresAt > Date.now() && cached.layouts === currentLayouts) {
					const response = await cached.promise;
					if (init?.signal?.aborted) {
						cancelResponseBody(response);
						throw new DOMException('Aborted', 'AbortError');
					}
					if (response !== null && !response.bodyUsed) {
						return response;
					}
				} else {
					cancelPrefetchedEntry(cached);
				}
			}
		}
		return globalThis.fetch(input, init);
	};

	const navCommitState: { container: Element | null; slotsSettled: Promise<void> | null } = { container: null, slotsSettled: null };
	let pendingScrollRestoreTimer: ReturnType<typeof setTimeout> | null = null;

	function clearNavCommitState(): void {
		navCommitState.container = null;
		navCommitState.slotsSettled = null;
	}

	function clearPendingScrollRestore(): void {
		if (pendingScrollRestoreTimer !== null) {
			clearTimeout(pendingScrollRestoreTimer);
			pendingScrollRestoreTimer = null;
		}
	}

	const transport = createStreamTransport({
		target,
		viewTransition: options?.viewTransition,
		fetch: fetchWithPrefetch,
		getCachedStream: (url, currentLayouts) => getCachedStream(url, currentLayouts),
		onCacheableStream: (url, entry) => putCachedStream(url, entry),
		onNavCommit: (container, _layoutChain, slotsSettled) => {
			navCommitState.container = container;
			navCommitState.slotsSettled = slotsSettled ?? null;
		},
	});
	let activeController: AbortController | null = null;
	let navSeq = 0;
	let currentLocation: RouterLocation = toLocation(new URL(window.location.href));

	const observedVisibleLinks = new Set<Element>();
	const visibleLinkObserver =
		enablePrefetch && typeof IntersectionObserver === 'function'
			? new IntersectionObserver(
					(entries, obs) => {
						if (isConstrainedNetwork()) {
							return;
						}
						for (const entry of entries) {
							if (!entry.isIntersecting) {
								continue;
							}
							obs.unobserve(entry.target);
							observedVisibleLinks.delete(entry.target);
							if (entry.target instanceof HTMLAnchorElement) {
								const url = resolveSameOriginLinkUrl(entry.target);
								if (url !== null) {
									prefetchRouteStream(toLocation(url).href);
									prefetchRouteChunks(url.pathname);
								}
							}
						}
					},
					{ rootMargin: '200px' },
				)
			: null;

	function observeVisibleLinks(root: ParentNode): void {
		if (visibleLinkObserver === null) {
			return;
		}
		for (const el of observedVisibleLinks) {
			if (!el.isConnected) {
				visibleLinkObserver.unobserve(el);
				observedVisibleLinks.delete(el);
			}
		}
		for (const link of root.querySelectorAll<HTMLAnchorElement>(linkSelector)) {
			if (getLinkPrefetchMode(link) === 'visible') {
				observedVisibleLinks.add(link);
				visibleLinkObserver.observe(link);
			}
		}
	}

	function findClosestLink(event: Event): HTMLAnchorElement | null {
		const evTarget = event.target;
		const startEl = evTarget instanceof Element ? evTarget : evTarget instanceof Node ? evTarget.parentElement : null;
		return startEl?.closest<HTMLAnchorElement>(linkSelector) ?? null;
	}

	function syncViewState(pathname: string, swappedContainer: Element | null): void {
		if (hoveredLink !== null && !hoveredLink.isConnected) {
			clearHoverTimer();
			hoveredLink = null;
		}
		updateActiveLinks(pathname, linkSelector, activeClassDefault);
		const scope = swappedContainer ?? document.querySelector(target);
		if (scope !== null) {
			chunkPrefetcher?.observe(scope);
			observeVisibleLinks(scope);
		}
		window.dispatchEvent(new CustomEvent('kelva:navigate', { detail: { pathname } }));
	}

	async function navigate(
		targetUrl: URL,
		navOptions: {
			readonly pushHistory: boolean;
			readonly replace?: boolean;
			readonly preserveScroll?: boolean;
			readonly restoreScrollKey?: number | null;
			readonly fallbackReload?: boolean;
			readonly bypassCache?: boolean;
		},
		redirectDepth = 0,
	): Promise<void> {
		if (disposed) {
			return;
		}
		if (redirectDepth > MAX_STREAM_REDIRECTS) {
			window.location.assign(targetUrl.href);
			return;
		}
		const scrollX = navOptions.preserveScroll ? window.scrollX : 0;
		const scrollY = navOptions.preserveScroll ? window.scrollY : 0;
		if (navOptions.pushHistory) {
			scrollHistory.saveCurrent();
		}
		const to = toLocation(targetUrl);
		const from = currentLocation;

		if (navOptions.bypassCache) {
			lruCache.delete(lruKeyFor(to.href));
		}

		navSeq += 1;
		clearPendingScrollRestore();
		activeController?.abort();
		const controller = new AbortController();
		activeController = controller;
		clearNavCommitState();

		const result = await transport.navigate({ to, from, replace: navOptions.replace === true, state: null, signal: controller.signal });

		if (disposed || controller.signal.aborted || result.kind === 'abort') {
			return;
		}

		if (result.kind === 'fallback') {
			if (navOptions.fallbackReload) {
				window.location.reload();
			} else {
				const fallbackUrl = parseHttpUrl(result.url ?? targetUrl.href, window.location.href);
				if (fallbackUrl !== null) {
					window.location.assign(fallbackUrl.href);
				}
			}
			return;
		}

		if (result.kind === 'redirect') {
			const redirectUrl = parseHttpUrl(result.to, window.location.origin);
			if (redirectUrl === null) {
				return;
			}
			if (redirectUrl.origin !== window.location.origin) {
				window.location.assign(redirectUrl.href);
				return;
			}
			await navigate(redirectUrl, { pushHistory: true, replace: result.replace ?? true }, redirectDepth + 1);
			return;
		}

		let committedTo = to;
		let redirectedHandled = false;
		if (result.kind === 'handled' && result.finalUrl !== undefined) {
			try {
				const resolved = new URL(result.finalUrl, window.location.origin);
				if (resolved.origin === window.location.origin) {
					committedTo = toLocation(resolved);
					redirectedHandled = true;
				}
			} catch {}
		}

		if (navOptions.pushHistory) {
			if (navOptions.replace === true || redirectedHandled) {
				scrollHistory.replace(window.history.state, committedTo.href);
			} else {
				scrollHistory.push(null, committedTo.href);
			}
		} else if (redirectedHandled) {
			scrollHistory.replace(window.history.state, committedTo.href);
		}

		currentLocation = committedTo;
		syncViewState(committedTo.pathname, navCommitState.container);
		if (navOptions.preserveScroll) {
			window.scrollTo(scrollX, scrollY);
		} else if (navOptions.restoreScrollKey !== undefined && navOptions.restoreScrollKey !== null) {
			const restoreKey = navOptions.restoreScrollKey;
			const settledPromise = navCommitState.slotsSettled;
			if (settledPromise !== null) {
				let restored = false;
				const doRestore = (): void => {
					if (restored || disposed || controller.signal.aborted || activeController !== controller) {
						return;
					}
					restored = true;
					clearPendingScrollRestore();
					scrollHistory.restore(restoreKey);
				};
				pendingScrollRestoreTimer = setTimeout(doRestore, SCROLL_RESTORE_FALLBACK_MS);
				void settledPromise.then(doRestore);
			} else {
				scrollHistory.restore(restoreKey);
			}
		} else if (navOptions.pushHistory) {
			scrollToHashOrTop(committedTo.hash);
		}
	}

	function onClick(event: MouseEvent): void {
		if (event.defaultPrevented || isModifiedClick(event)) {
			return;
		}
		const link = findClosestLink(event);
		if (link === null) {
			return;
		}
		const nextUrl = resolveSameOriginLinkUrl(link);
		if (nextUrl === null) {
			return;
		}
		event.preventDefault();
		const isSameHref = toLocation(nextUrl).href === currentLocation.href;
		void navigate(nextUrl, { pushHistory: true, replace: isSameHref });
	}

	let hoverTimer: ReturnType<typeof setTimeout> | null = null;
	let hoveredLink: HTMLAnchorElement | null = null;

	function clearHoverTimer(): void {
		if (hoverTimer !== null) {
			clearTimeout(hoverTimer);
			hoverTimer = null;
		}
	}

	function triggerLinkPrefetch(link: HTMLAnchorElement): void {
		if (!enablePrefetch || disposed || isConstrainedNetwork()) {
			return;
		}
		const nextUrl = resolveSameOriginLinkUrl(link);
		if (nextUrl === null) {
			return;
		}
		const href = toLocation(nextUrl).href;
		if (href !== currentLocation.href) {
			prefetchRouteStream(href);
			prefetchRouteChunks(nextUrl.pathname);
		}
	}

	function onNavigationIntent(event: Event): void {
		if (!enablePrefetch || disposed) {
			return;
		}
		const link = findClosestLink(event);
		if (link === null || getLinkPrefetchMode(link) !== 'hover') {
			return;
		}
		if (event.type === 'pointerover') {
			if (link === hoveredLink) {
				return;
			}
			clearHoverTimer();
			hoveredLink = link;
			hoverTimer = setTimeout(() => {
				hoverTimer = null;
				if (hoveredLink === link) {
					triggerLinkPrefetch(link);
				}
			}, HOVER_DWELL_MS);
			return;
		}
		clearHoverTimer();
		triggerLinkPrefetch(link);
	}

	function onPointerOut(event: PointerEvent): void {
		if (hoveredLink === null) {
			return;
		}
		const related = event.relatedTarget;
		if (related instanceof Node && hoveredLink.contains(related)) {
			return;
		}
		clearHoverTimer();
		hoveredLink = null;
	}

	function onPopState(event: PopStateEvent): void {
		const targetKey = readHistoryScrollKey(event.state);
		void navigate(new URL(window.location.href), { pushHistory: false, restoreScrollKey: targetKey });
	}

	function clearStreamCaches(): void {
		lruCache.clear();
		prefetchQueue.length = 0;
		queuedHrefs.clear();
		for (const entry of streamPrefetchCache.values()) {
			cancelPrefetchedEntry(entry);
		}
		streamPrefetchCache.clear();
	}

	const refreshNav = (): Promise<void> =>
		navigate(new URL(window.location.href), { pushHistory: false, replace: true, preserveScroll: true, fallbackReload: true, bypassCache: true });

	const softNav = async (url: string): Promise<void> => {
		if (disposed) {
			return;
		}
		const nextUrl = parseHttpUrl(url, window.location.href);
		if (nextUrl === null) {
			return;
		}
		if (nextUrl.origin !== window.location.origin) {
			window.location.assign(nextUrl.href);
			return;
		}
		clearStreamCaches();
		const isSameHref = toLocation(nextUrl).href === currentLocation.href;
		await navigate(nextUrl, { pushHistory: true, replace: isSameHref, bypassCache: true });
	};

	const applyRevalidatedStream = (headers: Headers): RevalidatedStreamConsumer | null => {
		if (disposed) {
			return null;
		}
		clearStreamCaches();
		const scrollX = window.scrollX;
		const scrollY = window.scrollY;
		let committedContainer: Element | null = null;
		let seq = 0;
		const applier = createRevalidatedStreamApplier(headers, {
			target,
			viewTransition: options?.viewTransition,
			isCancelled: () => disposed || seq !== navSeq,
			onNavCommit: (container) => {
				if (disposed || seq !== navSeq) {
					return;
				}
				committedContainer = container;
				currentLocation = toLocation(new URL(window.location.href));
				syncViewState(currentLocation.pathname, container);
				window.scrollTo(scrollX, scrollY);
			},
		});
		if (applier === null) {
			return null;
		}
		activeController?.abort();
		activeController = null;
		navSeq += 1;
		seq = navSeq;
		return {
			onChunk(chunk: KelvaStreamChunk): void | Promise<void> {
				if (disposed || seq !== navSeq) {
					return;
				}
				return applier.onChunk(chunk);
			},
			async finish(): Promise<void> {
				if (disposed || seq !== navSeq) {
					return;
				}
				await applier.finish();
				if (!disposed && seq === navSeq && committedContainer === null) {
					currentLocation = toLocation(new URL(window.location.href));
					updateActiveLinks(currentLocation.pathname, linkSelector, activeClassDefault);
				}
			},
		};
	};

	const host = globalThis as KelvaNavGlobal;
	host.__KELVA_NAV_REFRESH__ = refreshNav;

	function attachRuntimeHooks(): void {
		const rt = (getKelvaRuntime() as KelvaRuntimeNavHooks | undefined) ?? host.__KELVA__;
		if (rt !== undefined) {
			rt._nav = softNav;
			rt._refreshNav = refreshNav;
			rt._applyRevalidatedStream = applyRevalidatedStream;
			rt._invalidateStreamCache = clearStreamCaches;
		}
	}

	attachRuntimeHooks();

	document.addEventListener('click', onClick);
	window.addEventListener('popstate', onPopState);
	window.addEventListener('scroll', onScroll, { passive: true });
	if (enablePrefetch) {
		document.addEventListener('pointerover', onNavigationIntent, { passive: true });
		document.addEventListener('pointerout', onPointerOut, { passive: true });
		document.addEventListener('focusin', onNavigationIntent, { passive: true });
		document.addEventListener('touchstart', onNavigationIntent, { passive: true });
		observeVisibleLinks(document);
	}
	updateActiveLinks(currentLocation.pathname, linkSelector, activeClassDefault);
	if (document.readyState === 'loading') {
		domReadyListener = () => {
			domReadyListener = null;
			if (!disposed) {
				installNavExt(getKelvaRuntime());
				attachRuntimeHooks();
				if (enablePrefetch) {
					observeVisibleLinks(document);
				}
				updateActiveLinks(currentLocation.pathname, linkSelector, activeClassDefault);
			}
		};
		document.addEventListener('DOMContentLoaded', domReadyListener, { once: true });
	}

	return () => {
		if (disposed) {
			return;
		}
		disposed = true;
		clearPendingScrollRestore();
		clearHoverTimer();
		hoveredLink = null;
		if (prefetchLoadListener !== null) {
			window.removeEventListener('load', prefetchLoadListener);
			prefetchLoadListener = null;
		}
		if (cancelIdlePrefetchLoad !== null) {
			cancelIdlePrefetchLoad();
			cancelIdlePrefetchLoad = null;
		}
		scrollHistory.dispose();
		if (host.__KELVA_NAV_REFRESH__ === refreshNav) {
			delete host.__KELVA_NAV_REFRESH__;
		}
		const rt = (getKelvaRuntime() as KelvaRuntimeNavHooks | undefined) ?? host.__KELVA__;
		if (rt !== undefined) {
			if (rt._nav === softNav) {
				delete rt._nav;
			}
			if (rt._refreshNav === refreshNav) {
				delete rt._refreshNav;
			}
			if (rt._applyRevalidatedStream === applyRevalidatedStream) {
				delete rt._applyRevalidatedStream;
			}
			if (rt._invalidateStreamCache === clearStreamCaches) {
				delete rt._invalidateStreamCache;
			}
		}
		activeController?.abort();
		activeController = null;
		if (domReadyListener !== null) {
			document.removeEventListener('DOMContentLoaded', domReadyListener);
			domReadyListener = null;
		}
		document.removeEventListener('click', onClick);
		window.removeEventListener('popstate', onPopState);
		window.removeEventListener('scroll', onScroll);
		if (enablePrefetch) {
			document.removeEventListener('pointerover', onNavigationIntent);
			document.removeEventListener('pointerout', onPointerOut);
			document.removeEventListener('focusin', onNavigationIntent);
			document.removeEventListener('touchstart', onNavigationIntent);
		}
		observedVisibleLinks.clear();
		visibleLinkObserver?.disconnect();
		if (ownsPrefetcher) {
			chunkPrefetcher?.dispose();
		}
		clearStreamCaches();
	};
}
