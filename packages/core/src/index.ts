export type { FormProps, FormStatus } from './form';
export type {
	AnchorHTMLAttributes,
	AreaHTMLAttributes,
	BaseHTMLAttributes,
	ButtonHTMLAttributes,
	CanvasHTMLAttributes,
	ColHTMLAttributes,
	DataHTMLAttributes,
	DetailsHTMLAttributes,
	DialogHTMLAttributes,
	DOMEventHandlers,
	EmbedHTMLAttributes,
	EventHandler,
	FieldSetHTMLAttributes,
	FormHTMLAttributes,
	HTMLAttributes,
	IframeHTMLAttributes,
	ImgHTMLAttributes,
	InputHTMLAttributes,
	JSX,
	LabelHTMLAttributes,
	LinkHTMLAttributes,
	ListItemHTMLAttributes,
	MathMLAttributes,
	MaybeSignal,
	MediaHTMLAttributes,
	MetaHTMLAttributes,
	MeterHTMLAttributes,
	ModHTMLAttributes,
	ObjectHTMLAttributes,
	OptGroupHTMLAttributes,
	OptionHTMLAttributes,
	OrderedListHTMLAttributes,
	OutputHTMLAttributes,
	ProgressHTMLAttributes,
	QuoteHTMLAttributes,
	ScriptHTMLAttributes,
	SelectHTMLAttributes,
	SourceHTMLAttributes,
	StyleHTMLAttributes,
	StyleObject,
	SVGAttributes,
	TableCellHTMLAttributes,
	TextAreaHTMLAttributes,
	TimeHTMLAttributes,
	TrackHTMLAttributes,
} from './jsx-types';
export type { Cleanup, EffectCallback, KelvaContext, KelvaContextProviderProps, KelvaGlobal, MountCallback, MountOptions, MountTrigger } from './scope';
export type { ElementRef, ElementRefTarget, ReadonlySignal, Signal } from './signal';
export type { RpcAction, RpcActionMeta } from './ssr/rpc';
export type { StoreOptions } from './store';
export type { AsyncBoundaryProps, AsyncComponent, Component, ErrorBoundaryProps, KelvaElement, KelvaNode, LazyComponent, PortalProps, ServerHandle, TrustedHtml } from './types';

import { LAZY_EVENT_FLAGS } from './render';

export { Form, useFormStatus } from './form';
export { mount } from './render';
export { createContext, effectClient, onCleanup, onMountClient, ScopeRegistry, useContext } from './scope';
export { batch, computed, createEffect, isSignal, ref, signal, untracked } from './signal';
export { isStore, store } from './store';
export { AsyncBoundary, ErrorBoundary, Fragment, f64, i32, i64, isLazyComponent, isTrustedHtml, lazy, Portal, trustedHtml } from './types';

export interface LazyEventOptions {
	readonly preventDefault?: boolean;
	readonly stopPropagation?: boolean;
	readonly self?: boolean;
}

export function lazy$<Args extends unknown[], Result>(fn: (...args: Args) => Result | Promise<Result>, options?: LazyEventOptions): (...args: Args) => Promise<Result> {
	const wrapped = async (...args: Args): Promise<Result> => fn(...args);
	if (options !== undefined) {
		const flags = (options.preventDefault ? 1 : 0) | (options.stopPropagation ? 2 : 0) | (options.self ? 4 : 0);
		if (flags !== 0) {
			Object.defineProperty(wrapped, LAZY_EVENT_FLAGS, { value: flags, enumerable: false });
		}
	}
	return wrapped;
}
