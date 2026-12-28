import type { KbpFrameView } from '../loader';
import type { CompiledRoutePattern, PrefetchManifest, PrefetchPriority, WorkerInMessage, WorkerOutMessage } from './prefetch-shared';

import { toTrustedScriptUrl } from '../trusted-types';
import { compileDynamicRoutes, extractChunkId, isConstrainedNetwork, matchDynamicRoute, normalizeChunkBase, normalizeRoutePath, resolveChunkUrl } from './prefetch-shared';
import { getKelvaRuntime, isKvEventAttr, iterComputedEntries, scheduleIdle } from './runtime';

export type { PrefetchPriority } from './prefetch-shared';

export interface ChunkPrefetcherOptions {
	readonly root?: Document | Element;
	readonly chunkBase?: string;
	readonly rootMargin?: string;
	readonly observeVisibility?: boolean;
	readonly idlePrefetch?: boolean;
	readonly useWorker?: boolean;
	readonly serviceWorker?: boolean;
	readonly workerUrl?: string;
	readonly serviceWorkerUrl?: string;
	readonly serviceWorkerScope?: string;
	readonly manifestUrl?: string;
}

export interface ChunkPrefetcher {
	observe(container?: ParentNode): void;
	prefetchElement(el: Element, priority?: PrefetchPriority): void;
	prefetchSymbol(sym: string, priority?: PrefetchPriority): void;
	prefetchRoute(path: string, priority?: PrefetchPriority): void;
	resetForNavigation(): void;
	dispose(): void;
}

interface KelvaPrefetchGlobal {
	__KELVA_PREFETCH__?: ChunkPrefetcher;
}

function getChunkBase(override?: string): string {
	if (override !== undefined && override.length > 0) {
		return normalizeChunkBase(override);
	}
	const rtBase = getKelvaRuntime()?.chunkBase;
	if (rtBase !== undefined && rtBase.length > 0) {
		return normalizeChunkBase(rtBase);
	}
	if (typeof document !== 'undefined') {
		const attrBase = document.querySelector('script[data-kv-base]')?.getAttribute('data-kv-base');
		if (attrBase !== null && attrBase !== undefined && attrBase.length > 0) {
			return normalizeChunkBase(attrBase);
		}
	}
	return '/_kv/';
}

function collectInteractiveSelector(scope?: ParentNode): string {
	const attrs = new Set<string>(['data-kv-mount']);
	const addFrom = (el: Element): void => {
		const raw = el.getAttribute('data-kv-ev');
		if (raw === null) {
			return;
		}
		for (const part of raw.split(',')) {
			const name = part.trim();
			if (name.length > 0 && /^[a-zA-Z0-9_-]+$/.test(name)) {
				attrs.add(`data-kv-${name}`);
			}
		}
	};
	if (typeof document !== 'undefined') {
		for (const el of document.querySelectorAll('[data-kv-ev]')) {
			addFrom(el);
		}
	}
	if (scope !== undefined && scope !== document) {
		if (scope instanceof Element) {
			addFrom(scope);
		}
		for (const el of scope.querySelectorAll('[data-kv-ev]')) {
			addFrom(el);
		}
	}
	return Array.from(attrs, (a) => `[${a}]`).join(',');
}

function collectInteractiveElements(scope: ParentNode, selector: string): Element[] {
	const result: Element[] = [];
	if (scope instanceof Element && scope.matches(selector)) {
		result.push(scope);
	}
	for (const el of scope.querySelectorAll(selector)) {
		result.push(el);
	}
	return result;
}

function extractElementSymbols(el: Element): string[] {
	const syms: string[] = [];
	const mountRaw = el.getAttribute('data-kv-mount');
	if (mountRaw !== null) {
		const first = mountRaw.indexOf(':');
		const second = first >= 0 ? mountRaw.indexOf(':', first + 1) : -1;
		if (first >= 0 && second > first) {
			const symPart = mountRaw.slice(first + 1, second);
			for (const part of symPart.split(',')) {
				if (part.length > 0) {
					syms.push(part);
				}
			}
		}
	}
	for (const attr of el.attributes) {
		if (!isKvEventAttr(attr.name)) {
			continue;
		}
		const raw = attr.value;
		const pipe = raw.indexOf('|');
		const sym = pipe < 0 ? raw : raw.slice(0, pipe);
		if (sym.length > 0) {
			syms.push(sym);
		}
	}
	return syms;
}

function extractComputedSymbolsFromFrame(frame: KbpFrameView): string[] {
	const syms: string[] = [];
	iterComputedEntries(frame, (entry) => {
		if (entry.sym.length > 0) {
			syms.push(entry.sym);
		}
	});
	return syms;
}

function isNonLocalHttps(): boolean {
	if (typeof window === 'undefined') {
		return false;
	}
	const { protocol, hostname } = window.location;
	if (protocol !== 'https:') {
		return false;
	}
	return hostname !== 'localhost' && hostname !== '127.0.0.1' && hostname !== '[::1]' && !hostname.endsWith('.local');
}

export function initChunkPrefetcher(options?: ChunkPrefetcherOptions): ChunkPrefetcher {
	const preloaded = new Map<string, 'prefetch' | 'modulepreload'>();
	if (typeof document !== 'undefined' && document.head !== null) {
		for (const link of document.head.querySelectorAll('link[rel="modulepreload"], link[rel="prefetch"]')) {
			const href = link.getAttribute('href');
			if (href !== null && href.length > 0) {
				preloaded.set(href, link.getAttribute('rel') === 'modulepreload' ? 'modulepreload' : 'prefetch');
			}
		}
	}
	const scannedFrames = new WeakSet<KbpFrameView>();
	const chunkBase = getChunkBase(options?.chunkBase);
	const manifestUrl = options?.manifestUrl ?? `${chunkBase}prefetch-manifest.json`;
	const useWorker = options?.useWorker !== false;
	let disposed = false;
	let worker: Worker | null = null;
	let workerFailed = false;
	let swRegistration: ServiceWorkerRegistration | null = null;
	let backgroundStarted = false;
	let loadListener: (() => void) | null = null;
	let cancelBackgroundIdle: (() => void) | null = null;
	let cancelIdle: (() => void) | null = null;
	let unsubSoftNav: (() => void) | null = null;
	let interactiveSelector = collectInteractiveSelector(options?.root);

	let manifest: PrefetchManifest | null = null;
	let manifestPromise: Promise<void> | null = null;
	let manifestBuildHash: number | undefined;
	let dynamicRoutes: CompiledRoutePattern[] = [];
	const deferredSymbols: Array<{ readonly chunkId: string; readonly priority: PrefetchPriority }> = [];
	const deferredRoutes: Array<{ readonly route: string; readonly priority: PrefetchPriority }> = [];

	function warmServiceWorker(urls: readonly string[]): void {
		if (urls.length === 0) {
			return;
		}
		const target = swRegistration?.active ?? (typeof navigator !== 'undefined' ? navigator.serviceWorker?.controller : null);
		if (target === null || target === undefined) {
			return;
		}
		target.postMessage({ type: 'warm', urls, buildHash: getKelvaRuntime()?.buildHash || undefined, chunkBase });
	}

	function preloadUrl(href: string, priority: PrefetchPriority): boolean {
		if (disposed || typeof document === 'undefined' || document.head === null) {
			return false;
		}
		const mode = priority === 0 ? 'modulepreload' : 'prefetch';
		const existing = preloaded.get(href);
		if (existing === 'modulepreload' || (existing === 'prefetch' && mode === 'prefetch')) {
			return false;
		}
		preloaded.set(href, mode);
		const link = document.createElement('link');
		link.rel = mode;
		if (mode === 'prefetch') {
			link.as = 'script';
		}
		link.href = href;
		document.head.appendChild(link);
		return true;
	}

	function preloadBatch(urls: readonly string[], priority: PrefetchPriority): void {
		const added: string[] = [];
		for (const href of urls) {
			if (preloadUrl(href, priority)) {
				added.push(href);
			}
		}
		if (added.length > 0) {
			warmServiceWorker(added);
		}
	}

	function getActiveBuildHash(): number | undefined {
		const rt = getKelvaRuntime();
		if (rt !== undefined) {
			return rt.buildHash !== 0 ? rt.buildHash : undefined;
		}
		return manifest?.buildHash || undefined;
	}

	function expandChunkIdMain(chunkId: string, out: string[]): void {
		const activeHash = getActiveBuildHash();
		const mapped = manifest?.chunks?.[chunkId] ?? chunkId;
		const primary = resolveChunkUrl(mapped, chunkBase, activeHash);
		if (primary !== null) {
			out.push(primary);
		}
		const deps = manifest?.deps?.[chunkId];
		if (deps !== undefined) {
			for (const dep of deps) {
				const depUrl = resolveChunkUrl(dep, chunkBase);
				if (depUrl !== null) {
					out.push(depUrl);
				}
			}
		}
	}

	function expandRouteMain(routePath: string, out: string[]): void {
		if (manifest === null) {
			return;
		}
		const normalized = normalizeRoutePath(routePath);
		const chunkIds = manifest.routes?.[normalized] ?? matchDynamicRoute(dynamicRoutes, normalized);
		if (chunkIds === undefined) {
			return;
		}
		for (const chunkId of chunkIds) {
			expandChunkIdMain(chunkId, out);
		}
	}

	function postToWorker(msg: WorkerInMessage): boolean {
		if (worker === null || workerFailed || disposed) {
			return false;
		}
		try {
			worker.postMessage(msg);
			return true;
		} catch {
			workerFailed = true;
			worker = null;
			return false;
		}
	}

	function startWorker(workerUrl: string, initialManifest: PrefetchManifest): void {
		if (!useWorker || worker !== null || workerFailed || disposed || typeof Worker !== 'function') {
			return;
		}
		try {
			const w = new Worker(toTrustedScriptUrl(workerUrl), { type: 'module' });
			w.addEventListener('message', (event: MessageEvent<WorkerOutMessage>) => {
				if (disposed) {
					return;
				}
				const data = event.data;
				if (data !== null && typeof data === 'object' && data.type === 'preload' && Array.isArray(data.urls)) {
					preloadBatch(data.urls, data.priority);
				}
			});
			w.addEventListener('error', () => {
				workerFailed = true;
				worker?.terminate();
				worker = null;
			});
			worker = w;
			postToWorker({ type: 'init', chunkBase, buildHash: getKelvaRuntime()?.buildHash, manifestUrl, manifest: initialManifest });
		} catch {
			workerFailed = true;
			worker = null;
		}
	}

	function ensureManifestLoaded(force = false): void {
		if (disposed || (!force && (manifest !== null || manifestPromise !== null))) {
			return;
		}
		const buildHash = getKelvaRuntime()?.buildHash || undefined;
		const hasHash = buildHash !== undefined && buildHash !== 0;
		const targetUrl = hasHash ? `${manifestUrl}?v=${buildHash}` : manifestUrl;
		manifestBuildHash = buildHash;
		manifestPromise = globalThis
			.fetch(targetUrl, { credentials: 'same-origin', cache: hasHash ? 'force-cache' : 'no-cache', priority: 'low' } as RequestInit)
			.then((res) => (res.ok ? (res.json() as Promise<PrefetchManifest>) : null))
			.then((parsed) => {
				if (disposed || parsed === null || typeof parsed !== 'object') {
					return;
				}
				manifest = parsed;
				dynamicRoutes = compileDynamicRoutes(parsed.routes);
				if (useWorker && worker === null && !workerFailed) {
					const resolvedWorkerUrl = options?.workerUrl ?? (parsed.prefetchWorker ? resolveChunkUrl(parsed.prefetchWorker, chunkBase) : null);
					if (resolvedWorkerUrl !== null) {
						startWorker(resolvedWorkerUrl, parsed);
					}
				}
				const constrained = isConstrainedNetwork();
				const eagerUrls: string[] = [];
				const bgUrls: string[] = [];
				for (const item of deferredSymbols.splice(0)) {
					if (!constrained || item.priority < 2) {
						expandChunkIdMain(item.chunkId, item.priority === 0 ? eagerUrls : bgUrls);
					}
				}
				for (const item of deferredRoutes.splice(0)) {
					if (!constrained || item.priority < 2) {
						expandRouteMain(item.route, item.priority === 0 ? eagerUrls : bgUrls);
					}
				}
				if (eagerUrls.length > 0) {
					preloadBatch(eagerUrls, 0);
				}
				if (bgUrls.length > 0) {
					preloadBatch(bgUrls, 1);
				}
			})
			.catch(() => {})
			.finally(() => {
				manifestPromise = null;
			});
	}

	function registerServiceWorker(): void {
		if (options?.serviceWorker === false || !isNonLocalHttps() || typeof navigator === 'undefined' || !('serviceWorker' in navigator)) {
			return;
		}
		const baseSwUrl = options?.serviceWorkerUrl ?? `${chunkBase}prefetch-sw.js`;
		const params = new URLSearchParams();
		const buildHash = getKelvaRuntime()?.buildHash;
		if (buildHash !== undefined && buildHash !== 0) {
			params.set('v', String(buildHash));
		}
		params.set('base', chunkBase);
		const sep = baseSwUrl.includes('?') ? '&' : '?';
		const swUrl = `${baseSwUrl}${sep}${params.toString()}`;
		const swScope = options?.serviceWorkerScope ?? '/';
		void navigator.serviceWorker
			.register(toTrustedScriptUrl(swUrl), { scope: swScope, type: 'module' })
			.then((reg) => {
				if (disposed) {
					return;
				}
				swRegistration = reg;
				if (preloaded.size > 0) {
					warmServiceWorker(Array.from(preloaded.keys()));
				}
			})
			.catch(() => {});
	}

	function enqueueSymbols(symbols: readonly string[], priority: PrefetchPriority): void {
		if (disposed || symbols.length === 0) {
			return;
		}
		if (isConstrainedNetwork() && priority >= 2) {
			return;
		}
		if (postToWorker({ type: 'enqueue', symbols, priority })) {
			return;
		}
		const urls: string[] = [];
		for (const sym of symbols) {
			const chunkId = extractChunkId(sym);
			if (chunkId === null) {
				continue;
			}
			if (manifest !== null) {
				expandChunkIdMain(chunkId, urls);
			} else {
				if (priority <= 1) {
					const direct = resolveChunkUrl(chunkId, chunkBase, getActiveBuildHash());
					if (direct !== null) {
						urls.push(direct);
					}
				}
				deferredSymbols.push({ chunkId, priority });
				ensureManifestLoaded();
			}
		}
		if (urls.length > 0) {
			preloadBatch(urls, priority);
		}
	}

	function scanKbpFrames(priority: PrefetchPriority = 1): void {
		const rt = getKelvaRuntime();
		if (rt === undefined) {
			return;
		}
		const syms: string[] = [];
		for (const frame of rt.frames.values()) {
			if (scannedFrames.has(frame)) {
				continue;
			}
			scannedFrames.add(frame);
			for (const sym of extractComputedSymbolsFromFrame(frame)) {
				syms.push(sym);
			}
		}
		if (syms.length > 0) {
			enqueueSymbols(syms, priority);
		}
	}

	function prefetchSymbol(sym: string, priority: PrefetchPriority = 0): void {
		enqueueSymbols([sym], priority);
	}

	function prefetchElement(el: Element, priority: PrefetchPriority = 0): void {
		const syms = extractElementSymbols(el);
		if (syms.length > 0) {
			enqueueSymbols(syms, priority);
		}
		scanKbpFrames(priority);
	}

	function prefetchRoute(routePath: string, priority: PrefetchPriority = 3): void {
		if (disposed || routePath.length === 0) {
			return;
		}
		if (isConstrainedNetwork() && priority >= 2) {
			return;
		}
		if (postToWorker({ type: 'enqueue', routes: [routePath], priority })) {
			return;
		}
		if (manifest === null) {
			deferredRoutes.push({ route: routePath, priority });
			ensureManifestLoaded();
			return;
		}
		const urls: string[] = [];
		expandRouteMain(routePath, urls);
		if (urls.length > 0) {
			preloadBatch(urls, priority);
		}
	}

	const observedElements = new Set<Element>();
	const observer =
		options?.observeVisibility !== false && typeof IntersectionObserver === 'function'
			? new IntersectionObserver(
					(entries, obs) => {
						for (const entry of entries) {
							if (entry.isIntersecting) {
								prefetchElement(entry.target, 1);
								obs.unobserve(entry.target);
								observedElements.delete(entry.target);
							}
						}
					},
					{ rootMargin: options?.rootMargin ?? '200px' },
				)
			: null;

	function pruneDisconnectedObserved(): void {
		if (observer === null || observedElements.size === 0) {
			return;
		}
		for (const el of observedElements) {
			if (!el.isConnected) {
				observer.unobserve(el);
				observedElements.delete(el);
			}
		}
	}

	function observe(container?: ParentNode): void {
		if (disposed) {
			return;
		}
		const scope: ParentNode | undefined = container ?? (typeof document !== 'undefined' ? document : undefined);
		if (scope === undefined) {
			return;
		}
		pruneDisconnectedObserved();
		interactiveSelector = collectInteractiveSelector(scope);
		if (observer !== null) {
			for (const el of collectInteractiveElements(scope, interactiveSelector)) {
				observedElements.add(el);
				observer.observe(el);
			}
		}
		scanKbpFrames(1);
	}

	function cancelIdleSweep(): void {
		if (cancelIdle !== null) {
			cancelIdle();
			cancelIdle = null;
		}
	}

	function scheduleIdleSweep(container?: ParentNode): void {
		if (disposed || options?.idlePrefetch === false || isConstrainedNetwork()) {
			return;
		}
		cancelIdleSweep();
		cancelIdle = scheduleIdle(
			() => {
				cancelIdle = null;
				if (disposed) {
					return;
				}
				const scope: ParentNode | undefined = container ?? (typeof document !== 'undefined' ? document : undefined);
				if (scope === undefined) {
					return;
				}
				const syms: string[] = [];
				for (const el of collectInteractiveElements(scope, interactiveSelector)) {
					syms.push(...extractElementSymbols(el));
				}
				if (syms.length > 0) {
					enqueueSymbols(syms, 2);
				}
				scanKbpFrames(2);
			},
			{ timeout: 1000, fallbackDelay: 150 },
		);
	}

	const root: Document | Element | undefined = options?.root ?? (typeof document !== 'undefined' ? document : undefined);

	function cancelBackgroundStart(): void {
		if (loadListener !== null && typeof window !== 'undefined') {
			window.removeEventListener('load', loadListener);
			loadListener = null;
		}
		if (cancelBackgroundIdle !== null) {
			cancelBackgroundIdle();
			cancelBackgroundIdle = null;
		}
	}

	function startBackground(): void {
		if (disposed || backgroundStarted) {
			return;
		}
		backgroundStarted = true;
		cancelBackgroundStart();
		registerServiceWorker();
		if (root !== undefined) {
			observe(root);
			scheduleIdleSweep(root);
		}
	}

	function onIntent(ev: Event): void {
		const target = ev.target;
		const start = target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
		if (start === null) {
			return;
		}
		const matched = start.closest(interactiveSelector);
		if (matched !== null) {
			prefetchElement(matched, 0);
			startBackground();
		}
	}

	function resetForNavigation(): void {
		if (disposed) {
			return;
		}
		cancelIdleSweep();
		pruneDisconnectedObserved();
		deferredRoutes.length = 0;
		const currentHash = getKelvaRuntime()?.buildHash;
		if (currentHash !== undefined && currentHash !== 0 && manifestBuildHash !== undefined && currentHash !== manifestBuildHash) {
			manifest = null;
			dynamicRoutes = [];
			preloaded.clear();
		}
		postToWorker({ type: 'reset', buildHash: currentHash });
	}

	if (root !== undefined) {
		root.addEventListener('pointerover', onIntent, { passive: true });
		root.addEventListener('focusin', onIntent, { passive: true });
		root.addEventListener('touchstart', onIntent, { passive: true });
	}

	const queueBackgroundIdle = (): void => {
		if (disposed || backgroundStarted) {
			return;
		}
		cancelBackgroundIdle = scheduleIdle(
			() => {
				cancelBackgroundIdle = null;
				startBackground();
			},
			{ timeout: 2000, fallbackDelay: 250 },
		);
	};

	const scheduleBackgroundStart = (): void => {
		if (disposed || backgroundStarted) {
			return;
		}
		const fontsReady = typeof document !== 'undefined' ? document.fonts?.ready : undefined;
		if (fontsReady !== undefined) {
			void fontsReady.then(queueBackgroundIdle, queueBackgroundIdle);
		} else {
			queueBackgroundIdle();
		}
	};

	if (typeof window !== 'undefined' && typeof document !== 'undefined' && document.readyState !== 'complete') {
		loadListener = () => {
			loadListener = null;
			scheduleBackgroundStart();
		};
		window.addEventListener('load', loadListener, { once: true });
	} else {
		scheduleBackgroundStart();
	}

	const rt = getKelvaRuntime();
	if (rt !== undefined && typeof rt.onSoftNav === 'function') {
		unsubSoftNav = rt.onSoftNav(() => {
			resetForNavigation();
		});
	}

	const api: ChunkPrefetcher = {
		observe,
		prefetchElement,
		prefetchSymbol,
		prefetchRoute,
		resetForNavigation,
		dispose(): void {
			if (disposed) {
				return;
			}
			disposed = true;
			const host = globalThis as KelvaPrefetchGlobal;
			if (host.__KELVA_PREFETCH__ === api) {
				delete host.__KELVA_PREFETCH__;
			}
			cancelBackgroundStart();
			cancelIdleSweep();
			if (root !== undefined) {
				root.removeEventListener('pointerover', onIntent);
				root.removeEventListener('focusin', onIntent);
				root.removeEventListener('touchstart', onIntent);
			}
			observedElements.clear();
			observer?.disconnect();
			unsubSoftNav?.();
			unsubSoftNav = null;
			worker?.terminate();
			worker = null;
		},
	};
	return api;
}

export function getSpeculativePrefetcher(): ChunkPrefetcher | undefined {
	return (globalThis as KelvaPrefetchGlobal).__KELVA_PREFETCH__;
}

export function installSpeculativePrefetch(options?: ChunkPrefetcherOptions): ChunkPrefetcher {
	const host = globalThis as KelvaPrefetchGlobal;
	if (host.__KELVA_PREFETCH__ !== undefined) {
		return host.__KELVA_PREFETCH__;
	}
	const instance = initChunkPrefetcher(options);
	host.__KELVA_PREFETCH__ = instance;
	return instance;
}
