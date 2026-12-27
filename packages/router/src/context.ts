import type { Component, KelvaContext, KelvaNode, ReadonlySignal } from '@kelva/core';

import { computed, createContext, useContext } from '@kelva/core';

import type { NavigateOptions, ResolvedDocumentHead, RouteMatch, RouterInstance, RouterLocation, SearchParamsUpdater } from './types';

import { getRouterLoaderData } from './router';

export interface RouterContextValue {
	readonly router: RouterInstance;
	readonly fallback?: KelvaNode | (() => KelvaNode);
	readonly notFound?: KelvaNode | Component<Record<string, never>>;
}

export interface SlotContextValue {
	readonly router: RouterInstance;
	readonly depth: number;
}

export const RouterContext: KelvaContext<RouterContextValue | null> = createContext<RouterContextValue | null>(null);
export const SlotContext: KelvaContext<SlotContextValue | null> = createContext<SlotContextValue | null>(null);

export function findRouterContext(): RouterContextValue | null {
	return useContext(RouterContext);
}

export function findSlotContext(): SlotContextValue | null {
	return useContext(SlotContext);
}

export function useRouter(): RouterInstance {
	const ctx = findRouterContext();
	if (ctx === null) {
		throw new Error('useRouter() must be called inside a <Router> component');
	}
	return ctx.router;
}

export function useLocation(): ReadonlySignal<RouterLocation> {
	return useRouter().location;
}

export function useParams<Params extends Record<string, string> = Record<string, string>>(): ReadonlySignal<Params> {
	return useRouter().params as ReadonlySignal<Params>;
}

export function useSearchParams(): readonly [ReadonlySignal<URLSearchParams>, (next: SearchParamsUpdater, options?: NavigateOptions) => Promise<void>] {
	const router = useRouter();
	return [router.searchParams, router.setSearchParams] as const;
}

export function useDocumentHead(): ReadonlySignal<ResolvedDocumentHead> {
	return useRouter().head;
}

export function useMatch<Params extends Record<string, string> = Record<string, string>>(): ReadonlySignal<RouteMatch<Params> | null> {
	const slotCtx = findSlotContext();
	if (slotCtx !== null) {
		return computed<RouteMatch<Params> | null>(() => (slotCtx.router.matches.value[slotCtx.depth] as RouteMatch<Params> | undefined) ?? null);
	}
	const router = useRouter();
	return computed<RouteMatch<Params> | null>(() => {
		const list = router.matches.value;
		return (list[list.length - 1] as RouteMatch<Params> | undefined) ?? null;
	});
}

export function useLoaderData<T = unknown>(): ReadonlySignal<T> {
	const slotCtx = findSlotContext();
	if (slotCtx !== null) {
		return getRouterLoaderData(slotCtx.router, slotCtx.depth) as ReadonlySignal<T>;
	}
	const router = useRouter();
	return getRouterLoaderData(router, -1) as ReadonlySignal<T>;
}
