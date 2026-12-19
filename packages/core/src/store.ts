import type { Signal } from './signal';

import { batch, hasActiveConsumer, isSignal, signal, untracked } from './signal';

const STORE_KEY = Symbol.for('kelva.store');
const RAW_TARGET = Symbol.for('kelva.store.raw');

let builtInSymbols: Set<symbol> | null = null;
function getBuiltInSymbols(): Set<symbol> {
	if (builtInSymbols === null) {
		builtInSymbols = new Set<symbol>(
			Object.getOwnPropertyNames(Symbol)
				.map((key) => (Symbol as unknown as Record<string, unknown>)[key])
				.filter((value): value is symbol => typeof value === 'symbol'),
		);
	}
	return builtInSymbols;
}

const ARRAY_MUTATING_METHODS = ['push', 'pop', 'shift', 'unshift', 'splice', 'sort', 'reverse', 'fill', 'copyWithin'] as const;

let cachedArrayMutators: Map<PropertyKey, (this: unknown, ...args: unknown[]) => unknown> | null = null;
function getCachedArrayMutators(): Map<PropertyKey, (this: unknown, ...args: unknown[]) => unknown> {
	if (cachedArrayMutators === null) {
		cachedArrayMutators = new Map();
		for (const methodName of ARRAY_MUTATING_METHODS) {
			const orig = Array.prototype[methodName] as (this: unknown, ...args: unknown[]) => unknown;
			cachedArrayMutators.set(methodName, function (this: unknown, ...args: unknown[]): unknown {
				return batch(() => untracked(() => orig.apply(this, args)));
			});
		}
	}
	return cachedArrayMutators;
}

export interface StoreOptions {
	readonly deep?: boolean;
}

interface TargetState {
	readonly props: Map<PropertyKey, Signal<number>>;
	keys: Signal<number> | null;
	plainDataProps: Set<PropertyKey> | null;
}

const targetStates = new WeakMap<object, TargetState>();
const deepProxyCache = new WeakMap<object, object>();
const shallowProxyCache = new WeakMap<object, object>();

function getTargetState(target: object): TargetState {
	let state = targetStates.get(target);
	if (state === undefined) {
		state = { props: new Map(), keys: null, plainDataProps: null };
		targetStates.set(target, state);
	}
	return state;
}

function trackProp(state: TargetState, prop: PropertyKey): void {
	if (!hasActiveConsumer()) {
		return;
	}
	let sig = state.props.get(prop);
	if (sig === undefined) {
		sig = signal(0);
		state.props.set(prop, sig);
	}
	void sig.value;
}

function triggerProp(state: TargetState, prop: PropertyKey): void {
	const sig = state.props.get(prop);
	if (sig !== undefined) {
		sig.value = sig.peek() + 1;
	}
}

function trackKeys(state: TargetState): void {
	if (!hasActiveConsumer()) {
		return;
	}
	if (state.keys === null) {
		state.keys = signal(0);
	}
	void state.keys.value;
}

function triggerKeys(state: TargetState): void {
	if (state.keys !== null) {
		state.keys.value = state.keys.peek() + 1;
	}
}

function isArrayIndexKey(key: PropertyKey): boolean {
	if (typeof key !== 'string' || key.length === 0) {
		return false;
	}
	const num = Number(key);
	return Number.isInteger(num) && num >= 0 && num < 0xffff_ffff && String(num) === key;
}

function unwrapRaw<T>(value: T): T {
	if (typeof value !== 'object' || value === null) {
		return value;
	}
	const raw = (value as Record<symbol, unknown>)[RAW_TARGET];
	return raw !== undefined ? (raw as T) : value;
}

function isWrappable(value: unknown): value is object {
	if (typeof value !== 'object' || value === null) {
		return false;
	}
	if (isSignal(value) || isStore(value)) {
		return false;
	}
	if (Array.isArray(value)) {
		return true;
	}
	const proto = Object.getPrototypeOf(value) as unknown;
	return proto === Object.prototype || proto === null;
}

function createStoreProxy<T extends object>(rawTarget: T, deep: boolean): T {
	const cache = deep ? deepProxyCache : shallowProxyCache;
	const existing = cache.get(rawTarget);
	if (existing !== undefined) {
		return existing as T;
	}

	const state = getTargetState(rawTarget);

	const proxy = new Proxy(rawTarget, {
		get(target, prop, receiver) {
			if (prop === STORE_KEY) {
				return true;
			}
			if (prop === RAW_TARGET) {
				return target;
			}
			if (Array.isArray(target)) {
				const cachedMutator = getCachedArrayMutators().get(prop);
				if (cachedMutator !== undefined) {
					return cachedMutator;
				}
			}
			if (typeof prop !== 'symbol' || !getBuiltInSymbols().has(prop)) {
				trackProp(state, prop);
			}
			const result = Reflect.get(target, prop, receiver);
			if (deep && isWrappable(result)) {
				const desc = Reflect.getOwnPropertyDescriptor(target, prop);
				if (desc !== undefined && !desc.configurable && !desc.writable && desc.get === undefined) {
					return result;
				}
				return createStoreProxy(result, true);
			}
			return result;
		},

		set(target, prop, value, receiver) {
			const rawValue = unwrapRaw(value);
			const isArray = Array.isArray(target);
			const prevLength = isArray ? target.length : 0;
			const hadKey = Object.hasOwn(target, prop);

			if (hadKey && !(state.plainDataProps?.has(prop) ?? false)) {
				const desc = Reflect.getOwnPropertyDescriptor(target, prop);
				if (desc !== undefined && desc.set !== undefined) {
					return Reflect.set(target, prop, rawValue, receiver);
				}
				if (desc !== undefined && desc.get === undefined && desc.writable === true) {
					state.plainDataProps ??= new Set();
					state.plainDataProps.add(prop);
				}
			}

			const oldValue = hadKey ? Reflect.get(target, prop, target) : undefined;
			if (hadKey && Object.is(oldValue, rawValue)) {
				return true;
			}

			const result = Reflect.set(target, prop, rawValue, target);
			if (!result) {
				return false;
			}

			if (!hadKey) {
				state.plainDataProps ??= new Set();
				state.plainDataProps.add(prop);
			}

			batch(() => {
				if (!hadKey) {
					triggerProp(state, prop);
					triggerKeys(state);
				} else if (!Object.is(oldValue, rawValue)) {
					triggerProp(state, prop);
				}

				if (isArray) {
					const nextLength = target.length;
					if (prop === 'length' && nextLength < prevLength) {
						triggerKeys(state);
						for (const key of state.props.keys()) {
							if (isArrayIndexKey(key) && Number(key) >= nextLength) {
								triggerProp(state, key);
							}
						}
					} else if (prop !== 'length' && nextLength !== prevLength) {
						triggerProp(state, 'length');
						triggerKeys(state);
					}
				}
			});

			return true;
		},

		deleteProperty(target, prop) {
			const hadKey = Object.hasOwn(target, prop);
			const result = Reflect.deleteProperty(target, prop);
			if (result && hadKey) {
				state.plainDataProps?.delete(prop);
				batch(() => {
					triggerProp(state, prop);
					triggerKeys(state);
				});
			}
			return result;
		},

		has(target, prop) {
			if (typeof prop !== 'symbol' || !getBuiltInSymbols().has(prop)) {
				trackProp(state, prop);
			}
			return Reflect.has(target, prop);
		},

		ownKeys(target) {
			trackKeys(state);
			return Reflect.ownKeys(target);
		},

		defineProperty(target, prop, attributes) {
			const hadKey = Object.hasOwn(target, prop);
			const result = Reflect.defineProperty(target, prop, attributes);
			if (result) {
				state.plainDataProps?.delete(prop);
				batch(() => {
					triggerProp(state, prop);
					if (!hadKey) {
						triggerKeys(state);
					}
				});
			}
			return result;
		},
	});

	cache.set(rawTarget, proxy);
	return proxy;
}

export function store<T extends object>(initial: T, options?: StoreOptions): T {
	const deep = options?.deep ?? true;
	const raw = unwrapRaw(initial);
	return createStoreProxy(raw, deep);
}

export function isStore(value: unknown): boolean {
	return typeof value === 'object' && value !== null && (value as Record<symbol, unknown>)[STORE_KEY] === true;
}
