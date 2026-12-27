import type { KelvaNode, ReadonlySignal } from '@kelva/core';

import { computed, signal } from '@kelva/core';

import type { CompiledRoute } from './matcher';
import type {
	AnyRouteDefinition,
	NavigateOptions,
	ResolvedDocumentHead,
	RouteMatch,
	RouterInstance,
	RouterLocation,
	RouterOptions,
	RouterTransport,
	RouterTransportResult,
	SearchParamsUpdater,
	SpeculationRulesMode,
} from './types';

import { resolveDocumentHead } from './head';
import { compileRoutes, formatSearch, matchCompiledRoutes, parseLocation, toURLSearchParams } from './matcher';
import { buildLoaderCacheKey, RoutePrefetcher } from './prefetch';
import { createScrollHistory, readHistoryScrollKey, scrollToHashOrTop, unwrapHistoryState } from './scroll';
import { runWithViewTransition } from './transition';
import { isLinkActive, joinBase, normalizeBase, normalizePathname } from './url';

export function createCsrTransport(): RouterTransport {
	return {
		name: 'csr',
		navigate() {
			return { kind: 'csr' };
		},
	};
}

export type SlotToken =
	| { readonly kind: 'not-found' }
	| { readonly kind: 'loading' }
	| { readonly kind: 'error'; readonly error: unknown }
	| { readonly kind: 'passthrough'; readonly route: AnyRouteDefinition }
	| { readonly kind: 'component'; readonly route: AnyRouteDefinition; readonly component: (props: never) => KelvaNode };

const NOT_FOUND_TOKEN: SlotToken = { kind: 'not-found' };
const LOADING_TOKEN: SlotToken = { kind: 'loading' };
const failedDepthByError = new WeakMap<object, number>();

const MAX_REDIRECTS = 10;

interface RouterState {
	readonly location: RouterLocation;
	readonly matches: readonly RouteMatch[];
	readonly params: Record<string, string>;
	readonly searchParams: URLSearchParams;
	readonly loaderData: ReadonlyMap<AnyRouteDefinition, unknown>;
}

interface InternalRouterApi {
	getSlotToken(depth: number): ReadonlySignal<SlotToken | null>;
	getLoaderData(depth: number): ReadonlySignal<unknown>;
	observeVisibleLink(el: Element, callback: () => void): () => void;
}

const internalRouterMap = new WeakMap<RouterInstance, InternalRouterApi>();

function getInternalApi(router: RouterInstance): InternalRouterApi {
	const api = internalRouterMap.get(router);
	if (api === undefined) {
		throw new Error('Invalid router instance passed to <Router> or <Slot>');
	}
	return api;
}

export function getRouterSlotToken(router: RouterInstance, depth: number): ReadonlySignal<SlotToken | null> {
	return getInternalApi(router).getSlotToken(depth);
}

export function getRouterLoaderData(router: RouterInstance, depth: number): ReadonlySignal<unknown> {
	return getInternalApi(router).getLoaderData(depth);
}

export function observeRouterVisibleLink(router: RouterInstance, el: Element, callback: () => void): () => void {
	return getInternalApi(router).observeVisibleLink(el, callback);
}

function currentWindowHref(): string {
	return `${window.location.pathname}${window.location.search}${window.location.hash}`;
}

function readInitialLocation(base: string, initialUrl?: string): RouterLocation {
	if (initialUrl !== undefined) {
		return { ...parseLocation(initialUrl, '/', base), state: null };
	}
	if (typeof window !== 'undefined' && window.location !== undefined) {
		const initialState = window.history !== undefined ? unwrapHistoryState(window.history.state) : null;
		return { ...parseLocation(currentWindowHref(), '/', base), state: initialState };
	}
	return { pathname: '/', search: '', hash: '', href: '/', state: null };
}

function extractMergedParams(matches: readonly RouteMatch[]): Record<string, string> {
	const leaf = matches[matches.length - 1];
	return leaf === undefined ? {} : leaf.params;
}

function areParamsEqual(a: Record<string, string>, b: Record<string, string>): boolean {
	const keysA = Object.keys(a);
	const keysB = Object.keys(b);
	if (keysA.length !== keysB.length) {
		return false;
	}
	for (const key of keysA) {
		if (a[key] !== b[key]) {
			return false;
		}
	}
	return true;
}

function isPromiseLike<T>(value: T | Promise<T>): value is Promise<T> {
	return typeof value === 'object' && value !== null && 'then' in value && typeof (value as { then?: unknown }).then === 'function';
}

function hasPendingRouteWork(matches: readonly RouteMatch[], location: RouterLocation, prefetcher: RoutePrefetcher): boolean {
	for (const match of matches) {
		const route = match.route;
		if (route.component === undefined && route.load !== undefined && prefetcher.getResolvedComponent(route) === null) {
			return true;
		}
		const loader = prefetcher.getResolvedLoader(route);
		if (loader !== undefined) {
			const cacheKey = buildLoaderCacheKey(match.params, location.search);
			const cached = prefetcher.getCachedData(route, cacheKey);
			if (!cached.hit || !cached.fresh) {
				return true;
			}
		}
	}
	return false;
}

function collectFreshLoaderData(matches: readonly RouteMatch[], location: RouterLocation, prefetcher: RoutePrefetcher): Map<AnyRouteDefinition, unknown> {
	const map = new Map<AnyRouteDefinition, unknown>();
	for (const match of matches) {
		const route = match.route;
		const loader = prefetcher.getResolvedLoader(route);
		if (loader !== undefined) {
			const cacheKey = buildLoaderCacheKey(match.params, location.search);
			const cached = prefetcher.getCachedData(route, cacheKey);
			if (cached.hit) {
				map.set(route, cached.data);
			}
		}
	}
	return map;
}

export function performFullDocumentFallback(url: string, replace: boolean): void {
	if (typeof window === 'undefined') {
		return;
	}
	let resolved: URL;
	try {
		resolved = new URL(url, window.location.href);
	} catch {
		return;
	}
	if (resolved.protocol !== 'http:' && resolved.protocol !== 'https:') {
		return;
	}
	if (replace) {
		window.location.replace(resolved.href);
	} else {
		window.location.assign(resolved.href);
	}
}

export function createRouter(options: RouterOptions): RouterInstance {
	const base = normalizeBase(options.base);
	const routes = options.routes;
	const compiled: CompiledRoute[] = compileRoutes(routes);
	const transport = options.transport ?? createCsrTransport();
	const viewTransition = options.viewTransition === true;
	const defaultSpeculationRules: SpeculationRulesMode = transport.name === 'csr' ? false : 'prefetch';
	const prefetcher = new RoutePrefetcher(options.speculationRules ?? defaultSpeculationRules);
	const tokenCache = new WeakMap<AnyRouteDefinition, SlotToken>();

	const initialLocation = readInitialLocation(base, options.initialUrl);
	const initialMatches = matchCompiledRoutes(compiled, initialLocation.pathname);

	const routeState = signal<RouterState>({
		location: initialLocation,
		matches: initialMatches,
		params: extractMergedParams(initialMatches),
		searchParams: new URLSearchParams(initialLocation.search),
		loaderData: new Map<AnyRouteDefinition, unknown>(),
	});
	const isNavigating = signal<boolean>(false);
	const routeLoadError = signal<{ readonly error: unknown; readonly depth: number } | null>(null);

	const location = computed<RouterLocation>(() => routeState.value.location);
	const params = computed<Record<string, string>>(() => routeState.value.params);
	const searchParams = computed<URLSearchParams>(() => routeState.value.searchParams);
	const matches = computed<readonly RouteMatch[]>(() => routeState.value.matches);
	const head = computed<ResolvedDocumentHead>(() => {
		const state = routeState.value;
		return resolveDocumentHead(state.matches, state.params, state.location, base, (route) => prefetcher.getResolvedHead(route));
	});

	let navSeq = 0;
	let activeController: AbortController | null = null;
	let attachCount = 0;

	const scrollHistory = createScrollHistory();
	const handleWindowScroll = (): void => {
		scrollHistory.onScroll();
	};

	let sharedVisibleObserver: IntersectionObserver | null = null;
	const visibleLinkCallbacks = new WeakMap<Element, () => void>();

	function ensureVisibleObserver(): IntersectionObserver | null {
		if (sharedVisibleObserver !== null) {
			return sharedVisibleObserver;
		}
		if (typeof IntersectionObserver !== 'function') {
			return null;
		}
		sharedVisibleObserver = new IntersectionObserver(
			(entries, obs) => {
				for (const entry of entries) {
					if (!entry.isIntersecting) {
						continue;
					}
					obs.unobserve(entry.target);
					const cb = visibleLinkCallbacks.get(entry.target);
					if (cb !== undefined) {
						visibleLinkCallbacks.delete(entry.target);
						cb();
					}
				}
			},
			{ rootMargin: '200px' },
		);
		return sharedVisibleObserver;
	}

	function resolveRouteToken(route: AnyRouteDefinition): SlotToken {
		const cached = tokenCache.get(route);
		if (cached !== undefined) {
			return cached;
		}
		const resolved = prefetcher.getResolvedComponent(route);
		if (resolved !== null) {
			const token: SlotToken = { kind: 'component', route, component: resolved as (props: never) => KelvaNode };
			tokenCache.set(route, token);
			return token;
		}
		if (route.load !== undefined) {
			return LOADING_TOKEN;
		}
		const passthrough: SlotToken = { kind: 'passthrough', route };
		tokenCache.set(route, passthrough);
		return passthrough;
	}

	function commitState(nextLocation: RouterLocation, nextMatches: readonly RouteMatch[], nextLoaderData: ReadonlyMap<AnyRouteDefinition, unknown>): void {
		const prev = routeState.peek();
		const nextRawParams = extractMergedParams(nextMatches);
		const nextParams = areParamsEqual(prev.params, nextRawParams) ? prev.params : nextRawParams;
		const nextSearchParams = nextLocation.search === prev.location.search ? prev.searchParams : new URLSearchParams(nextLocation.search);
		routeState.value = { location: nextLocation, matches: nextMatches, params: nextParams, searchParams: nextSearchParams, loaderData: nextLoaderData };
	}

	function updateHistory(nextLocation: RouterLocation, replace: boolean, state: unknown): void {
		if (typeof window === 'undefined' || window.history === undefined) {
			return;
		}
		const targetHref = joinBase(nextLocation.href, base);
		const currentHref = currentWindowHref();
		if (replace) {
			const nextState = state !== undefined ? state : unwrapHistoryState(window.history.state);
			scrollHistory.replace(nextState, targetHref);
		} else if (targetHref !== currentHref || state !== undefined) {
			scrollHistory.push(state, targetHref);
		}
	}

	function applyNavigationScroll(nextLocation: RouterLocation, skipHistory: boolean, replace: boolean, restoreKey: number | null): void {
		if (typeof window === 'undefined' || typeof document === 'undefined') {
			return;
		}
		if (skipHistory) {
			scrollHistory.restore(restoreKey);
			return;
		}
		if (replace) {
			return;
		}
		scrollToHashOrTop(nextLocation.hash);
	}

	function computeErrorDepth(currentMatches: readonly RouteMatch[], targetMatches: readonly RouteMatch[], failedDepth: number): number {
		if (currentMatches === targetMatches) {
			return Math.max(0, failedDepth);
		}
		let sharedCount = 0;
		const maxSharedParents = Math.max(0, currentMatches.length - 1);
		while (sharedCount < maxSharedParents && sharedCount < targetMatches.length && currentMatches[sharedCount]?.route === targetMatches[sharedCount]?.route) {
			sharedCount += 1;
		}
		return Math.max(0, Math.min(failedDepth, sharedCount));
	}

	function enqueueMatchLoadTasks(
		tasks: Array<Promise<unknown>>,
		match: RouteMatch,
		search: string,
		searchParamsObj: URLSearchParams,
		abortSignal: AbortSignal,
		isPrefetch: boolean,
		onData?: (route: AnyRouteDefinition, data: unknown) => void,
		onError?: (err: unknown) => unknown,
	): void {
		const route = match.route;
		prefetcher.preloadChunks(route.chunks);
		const cacheKey = buildLoaderCacheKey(match.params, search);
		const loaderCtx = { params: match.params, searchParams: searchParamsObj, signal: abortSignal };
		const runLoader = (loader: NonNullable<AnyRouteDefinition['loader']>): Promise<unknown> => {
			let p: Promise<unknown> = prefetcher.loadRouteData(route, loader, cacheKey, loaderCtx, isPrefetch);
			if (onData !== undefined) {
				p = p.then((data) => {
					onData(route, data);
				});
			}
			return onError !== undefined ? p.catch(onError) : p;
		};

		const needsModule = route.component === undefined && route.load !== undefined && (isPrefetch || prefetcher.getResolvedComponent(route) === null);
		const moduleTask = needsModule ? (onError !== undefined ? prefetcher.loadRoute(route).catch(onError) : prefetcher.loadRoute(route)) : null;

		if (route.loader !== undefined) {
			tasks.push(runLoader(route.loader));
			if (moduleTask !== null) {
				tasks.push(moduleTask);
			}
		} else if (moduleTask !== null) {
			tasks.push(
				moduleTask.then(() => {
					const modLoader = prefetcher.getResolvedLoader(route);
					return modLoader !== undefined ? runLoader(modLoader) : undefined;
				}),
			);
		} else {
			const existingLoader = prefetcher.getResolvedLoader(route);
			if (existingLoader !== undefined) {
				tasks.push(runLoader(existingLoader));
			}
		}
	}

	function loadMatches(targetMatches: readonly RouteMatch[], targetLocation: RouterLocation, abortSignal: AbortSignal): Promise<Map<AnyRouteDefinition, unknown>> {
		const nextSearchParams = new URLSearchParams(targetLocation.search);
		const dataMap = new Map<AnyRouteDefinition, unknown>();
		const tasks: Array<Promise<unknown>> = [];
		let firstFailedDepth: number | null = null;

		for (let depth = 0; depth < targetMatches.length; depth += 1) {
			const match = targetMatches[depth];
			if (match === undefined) {
				continue;
			}
			enqueueMatchLoadTasks(
				tasks,
				match,
				targetLocation.search,
				nextSearchParams,
				abortSignal,
				false,
				(route, data) => dataMap.set(route, data),
				(err: unknown): never => {
					if (firstFailedDepth === null || depth < firstFailedDepth) {
						firstFailedDepth = depth;
					}
					throw err;
				},
			);
		}

		return Promise.all(tasks).then(
			() => dataMap,
			(err: unknown) => {
				if (err !== null && typeof err === 'object' && firstFailedDepth !== null) {
					failedDepthByError.set(err, firstFailedDepth);
				}
				throw err;
			},
		);
	}

	function extractFailedDepth(err: unknown, fallbackDepth: number): number {
		if (err !== null && typeof err === 'object') {
			const raw = failedDepthByError.get(err);
			if (raw !== undefined && Number.isFinite(raw)) {
				return raw;
			}
		}
		return fallbackDepth;
	}

	function runNavigation(
		target: string,
		optionsArg: NavigateOptions | undefined,
		skipHistory: boolean,
		redirectDepth: number,
		restoreScrollKey: number | null = null,
	): Promise<void> {
		if (redirectDepth > MAX_REDIRECTS) {
			const err = new Error(`Exceeded maximum route redirect limit (${MAX_REDIRECTS})`);
			routeLoadError.value = { error: err, depth: 0 };
			isNavigating.value = false;
			return Promise.reject(err);
		}

		navSeq += 1;
		const mySeq = navSeq;
		routeLoadError.value = null;
		activeController?.abort();
		const controller = new AbortController();
		activeController = controller;

		const from = routeState.peek().location;
		const replace = optionsArg?.replace ?? false;
		const hasExplicitState = optionsArg !== undefined && 'state' in optionsArg && optionsArg.state !== undefined;
		const hasExplicitNullState = optionsArg !== undefined && 'state' in optionsArg && optionsArg.state === null;
		const historyStateArg = hasExplicitState ? unwrapHistoryState(optionsArg.state) : hasExplicitNullState ? null : undefined;
		const nextLocationState =
			historyStateArg !== undefined
				? historyStateArg
				: replace
					? (from.state ?? (typeof window !== 'undefined' && window.history !== undefined ? unwrapHistoryState(window.history.state) : null))
					: null;
		const to: RouterLocation = { ...parseLocation(target, from.pathname, base), state: nextLocationState };

		const handleNavError = (targetMatches: readonly RouteMatch[], err: unknown): never => {
			if (mySeq === navSeq) {
				if (!controller.signal.aborted) {
					const fallbackDepth = Math.max(0, targetMatches.length - 1);
					const failedDepth = extractFailedDepth(err, fallbackDepth);
					routeLoadError.value = { error: err, depth: computeErrorDepth(routeState.peek().matches, targetMatches, failedDepth) };
				}
				isNavigating.value = false;
			}
			throw err;
		};

		const handleTransportResult = (result: RouterTransportResult): Promise<void> => {
			if (mySeq !== navSeq || controller.signal.aborted) {
				return Promise.resolve();
			}

			if (result.kind === 'abort') {
				isNavigating.value = false;
				return Promise.resolve();
			}

			if (result.kind === 'fallback') {
				isNavigating.value = false;
				performFullDocumentFallback(result.url ?? joinBase(to.href, base), replace);
				return Promise.resolve();
			}

			if (result.kind === 'redirect') {
				return runNavigation(result.to, { replace: result.replace ?? replace, state: optionsArg?.state }, skipHistory, redirectDepth + 1, restoreScrollKey);
			}

			const nextMatches = matchCompiledRoutes(compiled, to.pathname);
			const finishNavigation = (
				nextLoaderData: ReadonlyMap<AnyRouteDefinition, unknown>,
				useViewTransition: boolean,
				committedTo: RouterLocation = to,
				committedMatches: RouteMatch[] = nextMatches,
				committedReplace: boolean = replace,
			): Promise<void> => {
				const applyCommit = (): void => {
					if (!skipHistory) {
						updateHistory(committedTo, committedReplace, historyStateArg);
					}
					routeLoadError.value = null;
					commitState(committedTo, committedMatches, nextLoaderData);
					isNavigating.value = false;
					applyNavigationScroll(committedTo, skipHistory, committedReplace, restoreScrollKey);
				};
				return Promise.resolve(runWithViewTransition(useViewTransition, applyCommit));
			};

			if (result.kind === 'handled') {
				let committedTo = to;
				let committedMatches = nextMatches;
				let committedReplace = replace;
				if (result.finalUrl !== undefined && typeof window !== 'undefined' && window.location !== undefined) {
					try {
						const resolvedFinal = new URL(result.finalUrl, window.location.origin);
						if (resolvedFinal.origin === window.location.origin) {
							const finalTarget = `${resolvedFinal.pathname}${resolvedFinal.search}${resolvedFinal.hash}`;
							committedTo = { ...parseLocation(finalTarget, from.pathname, base), state: nextLocationState };
							committedMatches = matchCompiledRoutes(compiled, committedTo.pathname);
							committedReplace = true;
						}
					} catch {}
				}
				return finishNavigation(routeState.peek().loaderData, false, committedTo, committedMatches, committedReplace);
			}

			if (!hasPendingRouteWork(nextMatches, to, prefetcher)) {
				for (const match of nextMatches) {
					prefetcher.preloadChunks(match.route.chunks);
				}
				return finishNavigation(collectFreshLoaderData(nextMatches, to, prefetcher), viewTransition);
			}

			isNavigating.value = true;
			return loadMatches(nextMatches, to, controller.signal).then(
				(nextLoaderData) => {
					if (mySeq !== navSeq || controller.signal.aborted) {
						return;
					}
					return finishNavigation(nextLoaderData, viewTransition);
				},
				(err: unknown) => handleNavError(nextMatches, err),
			);
		};

		const transportOutput = transport.navigate({ to, from, replace, state: nextLocationState, signal: controller.signal });
		if (isPromiseLike(transportOutput)) {
			isNavigating.value = true;
			return transportOutput.then(handleTransportResult, (err: unknown) => handleNavError(matchCompiledRoutes(compiled, to.pathname), err));
		}

		return handleTransportResult(transportOutput);
	}

	if (hasPendingRouteWork(initialMatches, initialLocation, prefetcher)) {
		const initialSeq = navSeq;
		const initialController = new AbortController();
		activeController = initialController;
		isNavigating.value = true;
		void loadMatches(initialMatches, initialLocation, initialController.signal).then(
			(initialLoaderData) => {
				if (navSeq !== initialSeq || initialController.signal.aborted) {
					return;
				}
				const current = routeState.peek();
				routeState.value = { ...current, loaderData: initialLoaderData };
				isNavigating.value = false;
			},
			(err: unknown) => {
				if (navSeq === initialSeq && !initialController.signal.aborted) {
					const fallbackDepth = Math.max(0, initialMatches.length - 1);
					const failedDepth = extractFailedDepth(err, fallbackDepth);
					routeLoadError.value = { error: err, depth: computeErrorDepth(initialMatches, initialMatches, failedDepth) };
					isNavigating.value = false;
				}
			},
		);
	}

	function handlePopState(event: PopStateEvent): void {
		if (typeof window === 'undefined') {
			return;
		}
		const currentUrl = currentWindowHref();
		const restoreKey = readHistoryScrollKey(event.state);
		const unwrappedState = unwrapHistoryState(event.state);
		void runNavigation(currentUrl, { replace: true, state: unwrappedState }, true, 0, restoreKey).catch(() => {
			performFullDocumentFallback(currentUrl, true);
		});
	}

	function navigate(to: string, navOptions?: NavigateOptions): Promise<void> {
		return runNavigation(to, navOptions, false, 0);
	}

	function setSearchParams(next: SearchParamsUpdater, navOptions?: NavigateOptions): Promise<void> {
		const current = routeState.peek();
		let resolved: URLSearchParams;
		if (typeof next === 'function') {
			const draft = new URLSearchParams(current.searchParams);
			const returned = next(draft);
			resolved = returned === undefined ? draft : toURLSearchParams(returned);
		} else {
			resolved = toURLSearchParams(next);
		}
		const nextHref = `${current.location.pathname}${formatSearch(resolved)}${current.location.hash}`;
		return navigate(nextHref, navOptions);
	}

	function back(): void {
		if (typeof window !== 'undefined') {
			window.history.back();
		}
	}

	function forward(): void {
		if (typeof window !== 'undefined') {
			window.history.forward();
		}
	}

	async function prefetch(to: string): Promise<void> {
		const current = routeState.peek().location;
		const target = parseLocation(to, current.pathname, base);
		const matched = matchCompiledRoutes(compiled, target.pathname);
		const prefetchSearchParams = new URLSearchParams(target.search);
		const prefetchController = new AbortController();

		const tasks: Array<Promise<unknown>> = [];
		const ignoreErr = (): undefined => undefined;
		for (const match of matched) {
			enqueueMatchLoadTasks(tasks, match, target.search, prefetchSearchParams, prefetchController.signal, true, undefined, ignoreErr);
		}

		prefetcher.addSpeculationUrl(joinBase(target.href, base));

		if (transport.prefetch !== undefined) {
			tasks.push(Promise.resolve(transport.prefetch(target)).catch(() => undefined));
		}

		if (tasks.length > 0) {
			await Promise.all(tasks);
		}
	}

	function resolveHref(to: string): string {
		const current = routeState.peek().location;
		const target = parseLocation(to, current.pathname, base);
		return joinBase(target.href, base);
	}

	function isActive(to: string, exact = false): boolean {
		const currentPathname = location.value.pathname;
		const targetPathname = normalizePathname(parseLocation(to, currentPathname, base).pathname);
		return isLinkActive(currentPathname, targetPathname, exact);
	}

	function attach(): () => void {
		let detached = false;
		if (attachCount === 0 && typeof window !== 'undefined') {
			scrollHistory.init(currentWindowHref());
			window.addEventListener('popstate', handlePopState);
			window.addEventListener('scroll', handleWindowScroll, { passive: true });
		}
		attachCount += 1;

		return () => {
			if (detached) {
				return;
			}
			detached = true;
			attachCount -= 1;
			if (attachCount === 0) {
				activeController?.abort();
				activeController = null;
				scrollHistory.dispose();
				sharedVisibleObserver?.disconnect();
				sharedVisibleObserver = null;
				prefetcher.dispose();
				if (typeof window !== 'undefined') {
					window.removeEventListener('popstate', handlePopState);
					window.removeEventListener('scroll', handleWindowScroll);
				}
			}
		};
	}

	const router: RouterInstance = {
		base,
		routes,
		location,
		params,
		searchParams,
		matches,
		head,
		isNavigating,
		navigate,
		setSearchParams,
		back,
		forward,
		prefetch,
		resolveHref,
		isActive,
		attach,
	};

	internalRouterMap.set(router, {
		getSlotToken(depth: number): ReadonlySignal<SlotToken | null> {
			return computed<SlotToken | null>(() => {
				const currentMatches = routeState.value.matches;
				const loadErr = routeLoadError.value;
				if (loadErr !== null && depth === loadErr.depth) {
					return { kind: 'error', error: loadErr.error };
				}
				if (currentMatches.length === 0) {
					return depth === 0 ? NOT_FOUND_TOKEN : null;
				}
				const match = currentMatches[depth];
				if (match === undefined) {
					return null;
				}
				const token = resolveRouteToken(match.route);
				if (token === LOADING_TOKEN && loadErr !== null && depth < loadErr.depth && !isNavigating.value) {
					return { kind: 'error', error: loadErr.error };
				}
				return token;
			});
		},
		getLoaderData(depth: number): ReadonlySignal<unknown> {
			return computed<unknown>(() => {
				const state = routeState.value;
				const match = depth < 0 ? state.matches[state.matches.length - 1] : state.matches[depth];
				if (match === undefined) {
					return undefined;
				}
				return state.loaderData.get(match.route);
			});
		},
		observeVisibleLink(el: Element, callback: () => void): () => void {
			const obs = ensureVisibleObserver();
			if (obs === null) {
				return () => {};
			}
			visibleLinkCallbacks.set(el, callback);
			obs.observe(el);
			return () => {
				visibleLinkCallbacks.delete(el);
				obs.unobserve(el);
			};
		},
	});

	return router;
}
