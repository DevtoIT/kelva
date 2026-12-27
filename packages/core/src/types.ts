import type { ReadonlySignal } from './signal';

declare const i32Brand: unique symbol;
declare const i64Brand: unique symbol;
declare const f64Brand: unique symbol;
declare const trustedHtmlBrand: unique symbol;
declare const serverHandleBrand: unique symbol;
declare const serverHandleModeBrand: unique symbol;

export type i32 = number & { readonly [i32Brand]: true };
export type i64 = bigint & { readonly [i64Brand]: true };
export type f64 = number & { readonly [f64Brand]: true };

export function i32(value: number): i32 {
	return (value | 0) as i32;
}

export function i64(value: bigint | number): i64 {
	return (typeof value === 'bigint' ? value : BigInt(Math.trunc(value))) as i64;
}

export function f64(value: number): f64 {
	return value as f64;
}

export interface ServerHandle<Name extends string = string, Mode extends 'stateless' | 'stateful' | 'vault' = 'stateless'> {
	readonly [serverHandleBrand]: Name;
	readonly [serverHandleModeBrand]: Mode;
}

const TRUSTED_HTML_KEY = Symbol.for('kelva.trustedHtml');

export interface TrustedHtml {
	readonly [trustedHtmlBrand]: true;
	readonly html: string;
}

export function trustedHtml(html: string): TrustedHtml {
	return { [TRUSTED_HTML_KEY]: true, html } as unknown as TrustedHtml;
}

export function isTrustedHtml(value: unknown): value is TrustedHtml {
	return typeof value === 'object' && value !== null && (value as Record<symbol, unknown>)[TRUSTED_HTML_KEY] === true && typeof (value as { html?: unknown }).html === 'string';
}

export const ELEMENT_TYPE = Symbol.for('kelva.element');
export const LAZY_COMPONENT_KEY = Symbol.for('kelva.lazyComponent');

export function Fragment(props: { children?: KelvaNode }): KelvaNode {
	return props.children;
}

export interface AsyncBoundaryProps {
	readonly fallback?: KelvaNode | (() => KelvaNode);
	readonly errorFallback?: KelvaNode | ((error: unknown) => KelvaNode);
	readonly name?: string;
	readonly children?: KelvaNode;
}

export const AsyncBoundary: Component<AsyncBoundaryProps> = (props) => props.children ?? null;

export interface ErrorBoundaryProps {
	readonly fallback: KelvaNode | ((error: unknown, reset: () => void) => KelvaNode);
	readonly children?: KelvaNode;
}

export const ErrorBoundary: Component<ErrorBoundaryProps> = (props) => props.children ?? null;

export interface PortalProps {
	readonly target: Element | string;
	readonly children?: KelvaNode;
}

export const Portal: Component<PortalProps> = (props) => props.children ?? null;

export interface LazyComponentState<Props extends object = Record<string, never>> {
	status: 'idle' | 'pending' | 'resolved' | 'rejected';
	resolved: Component<Props> | null;
	error: unknown;
	promise: Promise<Component<Props>> | null;
}

export interface LazyComponent<Props extends object = Record<string, never>> {
	(props: Props): KelvaNode;
	readonly [LAZY_COMPONENT_KEY]: LazyComponentState<Props>;
	preload(): Promise<Component<Props>>;
}

export function lazy<Props extends object = Record<string, never>>(loader: () => Promise<{ readonly default: Component<Props> } | Component<Props>>): LazyComponent<Props> {
	const state: LazyComponentState<Props> = { status: 'idle', resolved: null, error: undefined, promise: null };

	const preload = (): Promise<Component<Props>> => {
		if (state.status === 'resolved' && state.resolved !== null) {
			return Promise.resolve(state.resolved);
		}
		if (state.promise !== null) {
			return state.promise;
		}
		state.status = 'pending';
		state.promise = loader().then(
			(mod) => {
				const comp = typeof mod === 'function' ? mod : mod.default;
				state.resolved = comp;
				state.status = 'resolved';
				return comp;
			},
			(err: unknown) => {
				state.error = err;
				state.status = 'rejected';
				state.promise = null;
				throw err;
			},
		);
		return state.promise;
	};

	const wrapper = ((props: Props): KelvaNode => {
		if (state.status === 'resolved' && state.resolved !== null) {
			return state.resolved(props);
		}
		return null;
	}) as LazyComponent<Props>;

	Object.defineProperty(wrapper, LAZY_COMPONENT_KEY, { value: state, enumerable: false });
	wrapper.preload = preload;
	return wrapper;
}

export function isLazyComponent(value: unknown): value is LazyComponent<Record<string, unknown>> {
	return typeof value === 'function' && LAZY_COMPONENT_KEY in value;
}

export type KelvaNode = KelvaElement | string | number | bigint | boolean | null | undefined | TrustedHtml | ReadonlySignal<KelvaNode> | (() => KelvaNode) | readonly KelvaNode[];

export type Component<Props extends object = Record<string, never>> = (props: Props) => KelvaNode;

export declare const asyncComponentBrand: unique symbol;

export type AsyncComponent<LoadedProps extends object, InputProps extends object = Record<never, never>> = ((props: Readonly<LoadedProps & InputProps>) => KelvaNode) & {
	readonly [asyncComponentBrand]?: readonly [InputProps];
};

export interface KelvaElement {
	readonly $$typeof: typeof ELEMENT_TYPE;
	readonly type: string | ((props: never) => KelvaNode);
	readonly props: Record<string, unknown>;
	readonly key: string | number | bigint | null | undefined;
}

export function isKelvaElement(value: unknown): value is KelvaElement {
	return typeof value === 'object' && value !== null && (value as { $$typeof?: unknown }).$$typeof === ELEMENT_TYPE;
}
