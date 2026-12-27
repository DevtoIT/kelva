import { isConstrainedNetwork, toTrustedScript } from '@kelva/core/internal';

import type { AnyRouteDefinition, DocumentHead, RouteCacheOptions, RouteLoader, RouteLoaderContext, SpeculationRulesMode } from './types';

export { isConstrainedNetwork };

type ResolvedRouteComponent = (props: never) => unknown;

interface SpeculationScriptConstructor {
	supports?(type: string): boolean;
}

const DEFAULT_PREFETCH_STALE_TIME_MS = 15_000;

interface CachedLoaderData {
	readonly data: unknown;
	readonly fetchedAt: number;
	readonly prefetched: boolean;
}

export type CachedDataLookup = { readonly hit: true; readonly data: unknown; readonly fresh: boolean } | { readonly hit: false };

export function buildLoaderCacheKey(params: Readonly<Record<string, string>>, search: string): string {
	const keys = Object.keys(params);
	if (keys.length === 0) {
		return search;
	}
	keys.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
	let out = '';
	for (let i = 0; i < keys.length; i += 1) {
		const k = keys[i] as string;
		if (i > 0) {
			out += '&';
		}
		out += `${encodeURIComponent(k)}=${encodeURIComponent(params[k] ?? '')}`;
	}
	return `${out}\0${search}`;
}

export class RoutePrefetcher {
	readonly #loaded = new Map<AnyRouteDefinition, ResolvedRouteComponent>();
	readonly #loadedHeads = new Map<AnyRouteDefinition, DocumentHead>();
	readonly #loadedLoaders = new Map<AnyRouteDefinition, RouteLoader<unknown, Record<string, string>>>();
	readonly #loadedStaleTimes = new Map<AnyRouteDefinition, number>();
	readonly #loadedCaches = new Map<AnyRouteDefinition, RouteCacheOptions>();
	readonly #inflight = new Map<AnyRouteDefinition, Promise<ResolvedRouteComponent | null>>();
	readonly #dataCache = new WeakMap<AnyRouteDefinition, Map<string, CachedLoaderData>>();
	readonly #inflightData = new WeakMap<AnyRouteDefinition, Map<string, { readonly promise: Promise<unknown>; readonly signal: AbortSignal }>>();
	readonly #preloadedChunks = new Set<string>();
	#preloadedSeeded: boolean = false;
	readonly #speculationUrls = new Set<string>();
	readonly #pendingSpeculationUrls = new Set<string>();
	readonly #speculationScripts: HTMLScriptElement[] = [];
	readonly #speculationMode: 'prefetch' | 'prerender' | null;
	#speculationFlushScheduled: boolean = false;
	#disposeGen: number = 0;

	constructor(speculationRules: SpeculationRulesMode = 'prefetch') {
		if (speculationRules === false) {
			this.#speculationMode = null;
		} else if (speculationRules === true) {
			this.#speculationMode = 'prefetch';
		} else {
			this.#speculationMode = speculationRules;
		}
		this.#seedPreloadedChunks();
	}

	#seedPreloadedChunks(): void {
		if (this.#preloadedSeeded || typeof document === 'undefined' || document.head === null) {
			return;
		}
		this.#preloadedSeeded = true;
		for (const link of document.head.querySelectorAll('link[rel="modulepreload"], link[rel="preload"][as="style"], link[rel="stylesheet"]')) {
			const href = link.getAttribute('href');
			if (href !== null && href.length > 0) {
				this.#preloadedChunks.add(href);
			}
		}
	}

	getResolvedComponent(route: AnyRouteDefinition): ResolvedRouteComponent | null {
		if (route.component !== undefined) {
			return route.component;
		}
		return this.#loaded.get(route) ?? null;
	}

	getResolvedHead(route: AnyRouteDefinition): DocumentHead | undefined {
		if (route.head !== undefined) {
			return route.head;
		}
		return this.#loadedHeads.get(route);
	}

	getResolvedLoader(route: AnyRouteDefinition): RouteLoader<unknown, Record<string, string>> | undefined {
		if (route.loader !== undefined) {
			return route.loader;
		}
		return this.#loadedLoaders.get(route);
	}

	getStaleTime(route: AnyRouteDefinition): number {
		const explicit = route.staleTime ?? this.#loadedStaleTimes.get(route);
		if (explicit !== undefined) {
			return explicit;
		}
		const cache = route.cache ?? this.#loadedCaches.get(route);
		if (cache !== undefined) {
			if (cache.scope === 'no-store') {
				return 0;
			}
			if (typeof cache.clientTtl === 'number') {
				return Math.max(0, cache.clientTtl * 1000);
			}
		}
		return 0;
	}

	#hasExplicitStaleTime(route: AnyRouteDefinition): boolean {
		if (route.staleTime !== undefined || this.#loadedStaleTimes.has(route)) {
			return true;
		}
		const cache = route.cache ?? this.#loadedCaches.get(route);
		return cache !== undefined && (cache.scope === 'no-store' || typeof cache.clientTtl === 'number');
	}

	getCachedData(route: AnyRouteDefinition, cacheKey: string): CachedDataLookup {
		const routeMap = this.#dataCache.get(route);
		const entry = routeMap?.get(cacheKey);
		if (entry === undefined) {
			return { hit: false };
		}
		const staleTime = this.#hasExplicitStaleTime(route) ? this.getStaleTime(route) : entry.prefetched ? DEFAULT_PREFETCH_STALE_TIME_MS : 0;
		const fresh = staleTime > 0 && Date.now() - entry.fetchedAt <= staleTime;
		return { hit: true, data: entry.data, fresh };
	}

	loadRouteData(
		route: AnyRouteDefinition,
		loader: RouteLoader<unknown, Record<string, string>>,
		cacheKey: string,
		context: RouteLoaderContext<Record<string, string>>,
		prefetched = false,
	): Promise<unknown> {
		const cached = this.getCachedData(route, cacheKey);
		if (cached.hit && cached.fresh) {
			return Promise.resolve(cached.data);
		}

		let inflightMap = this.#inflightData.get(route);
		const pending = inflightMap?.get(cacheKey);
		if (pending !== undefined && !pending.signal.aborted) {
			return pending.promise;
		}

		if (inflightMap === undefined) {
			inflightMap = new Map();
			this.#inflightData.set(route, inflightMap);
		}
		const activeInflightMap = inflightMap;

		const promise = Promise.resolve()
			.then(() => loader(context))
			.then((data) => {
				let routeMap = this.#dataCache.get(route);
				if (routeMap === undefined) {
					routeMap = new Map();
					this.#dataCache.set(route, routeMap);
				}
				routeMap.set(cacheKey, { data, fetchedAt: Date.now(), prefetched });
				if (activeInflightMap.get(cacheKey)?.promise === promise) {
					activeInflightMap.delete(cacheKey);
				}
				return data;
			})
			.catch((err: unknown) => {
				if (activeInflightMap.get(cacheKey)?.promise === promise) {
					activeInflightMap.delete(cacheKey);
				}
				throw err;
			});

		activeInflightMap.set(cacheKey, { promise, signal: context.signal });
		return promise;
	}

	loadRoute(route: AnyRouteDefinition): Promise<ResolvedRouteComponent | null> {
		if (route.component !== undefined) {
			return Promise.resolve(route.component);
		}
		const cached = this.#loaded.get(route);
		if (cached !== undefined) {
			return Promise.resolve(cached);
		}
		if (route.load === undefined) {
			return Promise.resolve(null);
		}
		const pending = this.#inflight.get(route);
		if (pending !== undefined) {
			return pending;
		}

		const loader = route.load;
		const promise = Promise.resolve()
			.then(() => loader())
			.then((mod) => {
				const comp = typeof mod === 'function' ? mod : mod.default;
				if (typeof comp !== 'function') {
					throw new Error(`Route "${route.id ?? route.path}" did not export a default component`);
				}
				if (typeof mod !== 'function') {
					if (mod.head !== undefined) {
						this.#loadedHeads.set(route, mod.head);
					}
					if (typeof mod.loader === 'function') {
						this.#loadedLoaders.set(route, mod.loader);
					}
					if (typeof mod.staleTime === 'number') {
						this.#loadedStaleTimes.set(route, mod.staleTime);
					}
					if (mod.cache !== undefined && typeof mod.cache === 'object' && mod.cache !== null) {
						this.#loadedCaches.set(route, mod.cache);
					}
				}
				this.#loaded.set(route, comp);
				this.#inflight.delete(route);
				return comp;
			})
			.catch((err: unknown) => {
				this.#inflight.delete(route);
				throw err;
			});

		this.#inflight.set(route, promise);
		return promise;
	}

	preloadChunks(chunks: readonly string[] | undefined): void {
		if (chunks === undefined || chunks.length === 0 || typeof document === 'undefined' || document.head === null) {
			return;
		}
		this.#seedPreloadedChunks();
		for (const href of chunks) {
			if (href === '' || this.#preloadedChunks.has(href)) {
				continue;
			}
			this.#preloadedChunks.add(href);
			const link = document.createElement('link');
			const cleanPath = href.split(/[?#]/, 1)[0] ?? href;
			if (cleanPath.endsWith('.css')) {
				link.rel = 'preload';
				link.as = 'style';
			} else {
				link.rel = 'modulepreload';
				link.crossOrigin = '';
			}
			link.href = href;
			document.head.appendChild(link);
		}
	}

	addSpeculationUrl(url: string): void {
		if (this.#speculationMode === null || typeof document === 'undefined' || document.head === null) {
			return;
		}
		if (!supportsSpeculationRules() || this.#speculationUrls.has(url)) {
			return;
		}
		this.#speculationUrls.add(url);
		this.#pendingSpeculationUrls.add(url);

		if (this.#speculationFlushScheduled) {
			return;
		}
		this.#speculationFlushScheduled = true;
		const gen = this.#disposeGen;
		queueMicrotask(() => {
			this.#speculationFlushScheduled = false;
			if (gen !== this.#disposeGen || this.#speculationMode === null || this.#pendingSpeculationUrls.size === 0 || typeof document === 'undefined' || document.head === null) {
				this.#pendingSpeculationUrls.clear();
				return;
			}
			const urls = Array.from(this.#pendingSpeculationUrls);
			this.#pendingSpeculationUrls.clear();
			const script = document.createElement('script');
			script.type = 'speculationrules';
			script.setAttribute('data-kv-speculation', '');
			try {
				script.textContent = toTrustedScript(JSON.stringify({ [this.#speculationMode]: [{ urls }] }));
				document.head.appendChild(script);
				this.#speculationScripts.push(script);
			} catch {}
		});
	}

	dispose(): void {
		this.#disposeGen += 1;
		for (const script of this.#speculationScripts) {
			script.remove();
		}
		this.#speculationScripts.length = 0;
		this.#pendingSpeculationUrls.clear();
		this.#speculationUrls.clear();
	}
}

export function supportsSpeculationRules(): boolean {
	if (typeof HTMLScriptElement === 'undefined') {
		return false;
	}
	const ctor = HTMLScriptElement as unknown as SpeculationScriptConstructor;
	return typeof ctor.supports === 'function' && ctor.supports('speculationrules');
}
