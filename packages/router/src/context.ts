import type { Component, KelvaNode, ReadonlySignal } from '@kelva/core';
import type { ComponentScope } from '@kelva/core/internal';

import { computed } from '@kelva/core';
import { getCurrentScope } from '@kelva/core/internal';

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

const routerContextMap = new WeakMap<ComponentScope, RouterContextValue>();
const slotContextMap = new WeakMap<ComponentScope, SlotContextValue>();

export function setRouterContext(scope: ComponentScope, value: RouterContextValue): void {
	routerContextMap.set(scope, value);
}

export function setSlotContext(scope: ComponentScope, value: SlotContextValue): void {
	slotContextMap.set(scope, value);
}

function findInScope<T>(map: WeakMap<ComponentScope, T>, startScope: ComponentScope | null): T | null {
	let cursor = startScope;
	while (cursor !== null) {
		const ctx = map.get(cursor);
		if (ctx !== undefined) {
			return ctx;
		}
		cursor = cursor.parent;
	}
	return null;
}

export function findRouterContext(startScope: ComponentScope | null = getCurrentScope()): RouterContextValue | null {
	return findInScope(routerContextMap, startScope);
}

export function findSlotContext(startScope: ComponentScope | null = getCurrentScope()): SlotContextValue | null {
	return findInScope(slotContextMap, startScope);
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
	const scope = getCurrentScope();
	const slotCtx = findSlotContext(scope);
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
	const scope = getCurrentScope();
	const slotCtx = findSlotContext(scope);
	if (slotCtx !== null) {
		return getRouterLoaderData(slotCtx.router, slotCtx.depth) as ReadonlySignal<T>;
	}
	const router = useRouter();
	return getRouterLoaderData(router, -1) as ReadonlySignal<T>;
}
