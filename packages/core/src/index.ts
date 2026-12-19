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
export type { Cleanup, EffectCallback, KelvaGlobal, MountCallback, MountOptions, MountTrigger } from './scope';
export type { ElementRef, ElementRefTarget, ReadonlySignal, Signal } from './signal';
export type { StoreOptions } from './store';
export type { AsyncBoundaryProps, Component, KelvaElement, KelvaNode, LazyComponent, ServerHandle, TrustedHtml } from './types';

export { mount } from './render';
export { effectClient, onMountClient, ScopeRegistry } from './scope';
export { batch, computed, isSignal, ref, signal, untracked } from './signal';
export { isStore, store } from './store';
export { AsyncBoundary, Fragment, f64, i32, i64, isLazyComponent, isTrustedHtml, lazy, trustedHtml } from './types';

export function lazy$<Args extends unknown[], Result>(fn: (...args: Args) => Result | Promise<Result>): (...args: Args) => Promise<Result> {
	return async (...args: Args): Promise<Result> => fn(...args);
}
