import type { Component, KelvaNode } from './types';

import { createEffect, onCleanup, runWithCleanupRegistrar, untracked } from './signal';
import { scheduleIdle } from './ssr/runtime';

export { onCleanup };

export interface KelvaGlobal {
	scopes: Map<number, unknown>;
	[key: string]: unknown;
}

declare global {
	var __KELVA__: KelvaGlobal | undefined;
}

function ensureScopeRegistry(): Map<number, unknown> {
	const existing = globalThis.__KELVA__;
	if (typeof existing === 'object' && existing !== null) {
		if (!(existing.scopes instanceof Map)) {
			existing.scopes = new Map<number, unknown>();
		}
		return existing.scopes;
	}
	const scopes = new Map<number, unknown>();
	globalThis.__KELVA__ = { scopes };
	return scopes;
}

export function getScopeRegistry(): Map<number, unknown> {
	return ensureScopeRegistry();
}

export const ScopeRegistry: Map<number, unknown> = /* @__PURE__ */ new Proxy({} as Map<number, unknown>, {
	get(_target, prop) {
		const map = ensureScopeRegistry();
		const value = Reflect.get(map, prop, map) as unknown;
		return typeof value === 'function' ? (value as (...args: unknown[]) => unknown).bind(map) : value;
	},
});

export type Cleanup = () => void;
export type MountCallback = ((rootEl: Element) => Cleanup | undefined) | ((rootEl: Element) => void);
export type EffectCallback = (() => Cleanup | undefined) | (() => void);
export type MountTrigger = 'load' | 'visible' | 'idle' | 'interaction' | { readonly media: string };

export interface MountOptions {
	readonly trigger?: MountTrigger;
}

export interface ComponentScope {
	readonly id: number;
	readonly registered: boolean;
	readonly parent: ComponentScope | null;
	readonly children: Set<ComponentScope>;
	readonly mountHooks: MountCallback[];
	readonly effectHooks: EffectCallback[];
	readonly cleanups: Array<() => void>;
	contexts: Map<symbol, unknown> | null;
	rootEl: Element | null;
	mounted: boolean;
	disposed: boolean;
}

export interface KelvaContextProviderProps<T> {
	readonly value: T;
	readonly children?: KelvaNode;
}

export interface KelvaContext<T> {
	readonly id: symbol;
	readonly defaultValue: T;
	readonly Provider: Component<KelvaContextProviderProps<T>>;
}

let nextCsrScopeId = -1;
let activeScope: ComponentScope | null = null;

export function createScope(parent: ComponentScope | null, registerInRegistry: boolean): ComponentScope {
	const id = registerInRegistry ? nextCsrScopeId-- : 0;
	const scope: ComponentScope = {
		id,
		registered: registerInRegistry,
		parent,
		children: new Set(),
		mountHooks: [],
		effectHooks: [],
		cleanups: [],
		contexts: null,
		rootEl: null,
		mounted: false,
		disposed: false,
	};
	if (parent !== null) {
		parent.children.add(scope);
	}
	if (registerInRegistry) {
		ensureScopeRegistry().set(id, scope);
	}
	return scope;
}

export function getCurrentScope(): ComponentScope | null {
	return activeScope;
}

export function runWithScopeOnly<T>(scope: ComponentScope, fn: () => T): T {
	const prev = activeScope;
	activeScope = scope;
	try {
		return fn();
	} finally {
		activeScope = prev;
	}
}

export function runWithScope<T>(scope: ComponentScope, fn: () => T): T {
	const prev = activeScope;
	activeScope = scope;
	try {
		return runWithCleanupRegistrar((cleanup) => addScopeCleanup(scope, cleanup), fn);
	} finally {
		activeScope = prev;
	}
}

export function createContext<T>(defaultValue: T): KelvaContext<T>;
export function createContext<T = unknown>(defaultValue?: T): KelvaContext<T>;
export function createContext<T>(defaultValue?: T): KelvaContext<T> {
	const id = Symbol('kelva.context');
	const Provider: Component<KelvaContextProviderProps<T>> = (props) => {
		const scope = activeScope;
		if (scope !== null) {
			scope.contexts ??= new Map<symbol, unknown>();
			scope.contexts.set(id, props.value);
		}
		return props.children ?? null;
	};
	return { id, defaultValue: defaultValue as T, Provider };
}

export function useContext<T>(context: KelvaContext<T>): T {
	let cursor = activeScope;
	while (cursor !== null) {
		if (cursor.contexts?.has(context.id)) {
			return cursor.contexts.get(context.id) as T;
		}
		cursor = cursor.parent;
	}
	return context.defaultValue;
}

export function addScopeCleanup(scope: ComponentScope, cleanup: () => void): void {
	if (scope.disposed) {
		untracked(cleanup);
		return;
	}
	scope.cleanups.push(cleanup);
}

function isScopeDisposed(scope: ComponentScope): boolean {
	return scope.disposed;
}

export function activateScope(scope: ComponentScope, fallbackRootEl: Element): void {
	if (scope.disposed || scope.mounted) {
		return;
	}
	scope.mounted = true;
	const targetEl = scope.rootEl ?? fallbackRootEl;
	scope.rootEl = targetEl;

	const mountHooks = scope.mountHooks.splice(0);
	for (const hook of mountHooks) {
		if (isScopeDisposed(scope)) {
			return;
		}
		const cleanup = runWithScope(scope, () => untracked(() => hook(targetEl)));
		if (typeof cleanup === 'function') {
			addScopeCleanup(scope, cleanup);
		}
	}

	const effectHooks = scope.effectHooks.splice(0);
	for (const hook of effectHooks) {
		if (isScopeDisposed(scope)) {
			return;
		}
		const stop = createEffect(() => runWithScopeOnly(scope, () => hook()));
		addScopeCleanup(scope, stop);
	}
}

export function disposeScope(scope: ComponentScope): void {
	if (scope.disposed) {
		return;
	}
	scope.disposed = true;
	scope.parent?.children.delete(scope);

	let firstError: unknown;
	let hasError = false;

	const runReverse = <T>(items: T[], fn: (item: T) => void): void => {
		for (let i = items.length - 1; i >= 0; i -= 1) {
			const item = items[i];
			if (item !== undefined) {
				try {
					fn(item);
				} catch (err) {
					if (!hasError) {
						firstError = err;
						hasError = true;
					}
				}
			}
		}
	};

	try {
		const children = Array.from(scope.children);
		scope.children.clear();
		runReverse(children, disposeScope);

		scope.mountHooks.length = 0;
		scope.effectHooks.length = 0;

		runReverse(scope.cleanups.splice(0), untracked);
	} finally {
		if (scope.registered) {
			ensureScopeRegistry().delete(scope.id);
		}
	}

	if (hasError) {
		throw firstError;
	}
}

function wrapTriggeredMount(fn: MountCallback, trigger: MountTrigger, scope: ComponentScope): MountCallback {
	if (trigger === 'load') {
		return fn;
	}
	return (rootEl: Element): Cleanup => {
		let cancelled = false;
		let innerCleanup: Cleanup | undefined;
		let stopTrigger: Cleanup | undefined;

		const run = (): void => {
			if (cancelled || scope.disposed) {
				return;
			}
			stopTrigger?.();
			stopTrigger = undefined;
			const res = runWithScope(scope, () => untracked(() => fn(rootEl)));
			if (typeof res === 'function') {
				if (cancelled || scope.disposed) {
					untracked(res);
				} else {
					innerCleanup = res;
				}
			}
		};

		if (trigger === 'visible' && typeof IntersectionObserver === 'function') {
			const obs = new IntersectionObserver(
				(entries) => {
					for (const entry of entries) {
						if (entry.isIntersecting) {
							run();
							break;
						}
					}
				},
				{ rootMargin: '200px' },
			);
			obs.observe(rootEl);
			stopTrigger = () => obs.disconnect();
		} else if (trigger === 'idle') {
			stopTrigger = scheduleIdle(run, { timeout: 2000, fallbackDelay: 1 });
		} else if (trigger === 'interaction') {
			const onInteract = (): void => run();
			rootEl.addEventListener('pointerdown', onInteract, { once: true, passive: true });
			rootEl.addEventListener('focusin', onInteract, { once: true, passive: true });
			rootEl.addEventListener('keydown', onInteract, { once: true, passive: true });
			stopTrigger = () => {
				rootEl.removeEventListener('pointerdown', onInteract);
				rootEl.removeEventListener('focusin', onInteract);
				rootEl.removeEventListener('keydown', onInteract);
			};
		} else if (typeof trigger === 'object' && typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
			const mql = window.matchMedia(trigger.media);
			if (mql.matches) {
				run();
			} else {
				const onChange = (ev: MediaQueryListEvent): void => {
					if (ev.matches) {
						run();
					}
				};
				mql.addEventListener('change', onChange);
				stopTrigger = () => mql.removeEventListener('change', onChange);
			}
		} else {
			run();
		}

		return () => {
			cancelled = true;
			stopTrigger?.();
			stopTrigger = undefined;
			innerCleanup?.();
			innerCleanup = undefined;
		};
	};
}

export function onMountClient(fn: MountCallback, options?: MountOptions): void {
	if (activeScope === null) {
		throw new Error('onMountClient() must be called inside a component render');
	}
	if (activeScope.disposed) {
		return;
	}
	const scope = activeScope;
	const trigger = options?.trigger;
	const hook = trigger !== undefined && trigger !== 'load' ? wrapTriggeredMount(fn, trigger, scope) : fn;
	if (scope.mounted) {
		const targetEl = scope.rootEl ?? (typeof document !== 'undefined' ? document.documentElement : null);
		if (targetEl !== null) {
			const cleanup = runWithScope(scope, () => untracked(() => hook(targetEl)));
			if (typeof cleanup === 'function') {
				addScopeCleanup(scope, cleanup);
			}
		}
		return;
	}
	scope.mountHooks.push(hook);
}

export function effectClient(fn: EffectCallback): void {
	if (activeScope === null) {
		throw new Error('effectClient() must be called inside a component render');
	}
	if (activeScope.disposed) {
		return;
	}
	if (activeScope.mounted) {
		const scope = activeScope;
		const stop = createEffect(() => runWithScopeOnly(scope, () => fn()));
		addScopeCleanup(scope, stop);
		return;
	}
	activeScope.effectHooks.push(fn);
}
