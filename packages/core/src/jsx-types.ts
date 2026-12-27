import type { ElementRefTarget, ReadonlySignal } from './signal';
import type { asyncComponentBrand, KelvaNode } from './types';

export type MaybeSignal<T> = T | ReadonlySignal<T> | (() => T);

export type EventHandler<E extends Event = Event> = (event: E) => unknown;

type StringStyleKeys = {
	[K in keyof CSSStyleDeclaration]: CSSStyleDeclaration[K] extends string ? K : never;
}[keyof CSSStyleDeclaration];

export type StyleObject = Partial<Record<Exclude<StringStyleKeys, 'cssText' | 'length' | 'parentRule'>, string | number | null | undefined>> & {
	[customProperty: `--${string}`]: string | number | null | undefined;
};

type EventModifierSuffix =
	| ''
	| 'prevent'
	| 'stop'
	| 'self'
	| 'prevent$stop'
	| 'stop$prevent'
	| 'prevent$self'
	| 'self$prevent'
	| 'stop$self'
	| 'self$stop'
	| 'prevent$stop$self'
	| 'prevent$self$stop'
	| 'stop$prevent$self'
	| 'stop$self$prevent'
	| 'self$prevent$stop'
	| 'self$stop$prevent';

interface BaseDOMEventHandlers {
	onAbort$: EventHandler<UIEvent>;
	onAnimationCancel$: EventHandler<AnimationEvent>;
	onAnimationEnd$: EventHandler<AnimationEvent>;
	onAnimationIteration$: EventHandler<AnimationEvent>;
	onAnimationStart$: EventHandler<AnimationEvent>;
	onBeforeInput$: EventHandler<InputEvent>;
	onBlur$: EventHandler<FocusEvent>;
	onCancel$: EventHandler<Event>;
	onChange$: EventHandler<Event>;
	onClick$: EventHandler<MouseEvent>;
	onClose$: EventHandler<Event>;
	onContextMenu$: EventHandler<MouseEvent>;
	onCopy$: EventHandler<ClipboardEvent>;
	onCut$: EventHandler<ClipboardEvent>;
	onDblClick$: EventHandler<MouseEvent>;
	onDrag$: EventHandler<DragEvent>;
	onDragEnd$: EventHandler<DragEvent>;
	onDragEnter$: EventHandler<DragEvent>;
	onDragLeave$: EventHandler<DragEvent>;
	onDragOver$: EventHandler<DragEvent>;
	onDragStart$: EventHandler<DragEvent>;
	onDrop$: EventHandler<DragEvent>;
	onError$: EventHandler<Event>;
	onFocus$: EventHandler<FocusEvent>;
	onFocusIn$: EventHandler<FocusEvent>;
	onFocusOut$: EventHandler<FocusEvent>;
	onGotPointerCapture$: EventHandler<PointerEvent>;
	onInput$: EventHandler<Event>;
	onInvalid$: EventHandler<Event>;
	onKeyDown$: EventHandler<KeyboardEvent>;
	onKeyPress$: EventHandler<KeyboardEvent>;
	onKeyUp$: EventHandler<KeyboardEvent>;
	onLoad$: EventHandler<Event>;
	onLostPointerCapture$: EventHandler<PointerEvent>;
	onMouseDown$: EventHandler<MouseEvent>;
	onMouseEnter$: EventHandler<MouseEvent>;
	onMouseLeave$: EventHandler<MouseEvent>;
	onMouseMove$: EventHandler<MouseEvent>;
	onMouseOut$: EventHandler<MouseEvent>;
	onMouseOver$: EventHandler<MouseEvent>;
	onMouseUp$: EventHandler<MouseEvent>;
	onPaste$: EventHandler<ClipboardEvent>;
	onPointerCancel$: EventHandler<PointerEvent>;
	onPointerDown$: EventHandler<PointerEvent>;
	onPointerEnter$: EventHandler<PointerEvent>;
	onPointerLeave$: EventHandler<PointerEvent>;
	onPointerMove$: EventHandler<PointerEvent>;
	onPointerOut$: EventHandler<PointerEvent>;
	onPointerOver$: EventHandler<PointerEvent>;
	onPointerUp$: EventHandler<PointerEvent>;
	onReset$: EventHandler<Event>;
	onScroll$: EventHandler<Event>;
	onScrollEnd$: EventHandler<Event>;
	onSelect$: EventHandler<Event>;
	onSubmit$: EventHandler<SubmitEvent>;
	onToggle$: EventHandler<Event>;
	onTouchCancel$: EventHandler<TouchEvent>;
	onTouchEnd$: EventHandler<TouchEvent>;
	onTouchMove$: EventHandler<TouchEvent>;
	onTouchStart$: EventHandler<TouchEvent>;
	onTransitionCancel$: EventHandler<TransitionEvent>;
	onTransitionEnd$: EventHandler<TransitionEvent>;
	onTransitionStart$: EventHandler<TransitionEvent>;
	onWheel$: EventHandler<WheelEvent>;
}

export type DOMEventHandlers = {
	[K in keyof BaseDOMEventHandlers as `${K & string}${EventModifierSuffix}`]?: BaseDOMEventHandlers[K];
};

export interface HTMLAttributes<T extends Element = HTMLElement> extends DOMEventHandlers {
	children?: KelvaNode;
	key?: string | number | bigint | null | undefined;
	ref?: ElementRefTarget<T> | undefined;
	accessKey?: MaybeSignal<string | null | undefined>;
	autoCapitalize?: MaybeSignal<string | null | undefined>;
	autoFocus?: MaybeSignal<boolean | undefined>;
	autofocus?: MaybeSignal<boolean | undefined>;
	class?: MaybeSignal<string | false | null | undefined>;
	className?: MaybeSignal<string | false | null | undefined>;
	contentEditable?: MaybeSignal<boolean | 'true' | 'false' | 'inherit' | 'plaintext-only' | null | undefined>;
	dir?: MaybeSignal<'ltr' | 'rtl' | 'auto' | null | undefined>;
	draggable?: MaybeSignal<boolean | 'true' | 'false' | null | undefined>;
	enterKeyHint?: MaybeSignal<'enter' | 'done' | 'go' | 'next' | 'previous' | 'search' | 'send' | null | undefined>;
	hidden?: MaybeSignal<boolean | 'until-found' | null | undefined>;
	id?: MaybeSignal<string | null | undefined>;
	inert?: MaybeSignal<boolean | undefined>;
	inputMode?: MaybeSignal<'none' | 'text' | 'tel' | 'url' | 'email' | 'numeric' | 'decimal' | 'search' | null | undefined>;
	is?: MaybeSignal<string | null | undefined>;
	lang?: MaybeSignal<string | null | undefined>;
	nonce?: MaybeSignal<string | null | undefined>;
	part?: MaybeSignal<string | null | undefined>;
	popover?: MaybeSignal<boolean | '' | 'auto' | 'manual' | null | undefined>;
	role?: MaybeSignal<string | null | undefined>;
	slot?: MaybeSignal<string | null | undefined>;
	spellCheck?: MaybeSignal<boolean | 'true' | 'false' | null | undefined>;
	spellcheck?: MaybeSignal<boolean | 'true' | 'false' | null | undefined>;
	style?: MaybeSignal<string | StyleObject | false | null | undefined>;
	tabIndex?: MaybeSignal<number | string | null | undefined>;
	tabindex?: MaybeSignal<number | string | null | undefined>;
	title?: MaybeSignal<string | null | undefined>;
	translate?: MaybeSignal<'yes' | 'no' | null | undefined>;
	[dataAttr: `data-${string}`]: MaybeSignal<string | number | boolean | null | undefined>;
	[ariaAttr: `aria-${string}`]: MaybeSignal<string | number | boolean | null | undefined>;
}

export interface AnchorHTMLAttributes<T extends Element = HTMLAnchorElement> extends HTMLAttributes<T> {
	download?: MaybeSignal<string | boolean | null | undefined>;
	href?: MaybeSignal<string | null | undefined>;
	hrefLang?: MaybeSignal<string | null | undefined>;
	ping?: MaybeSignal<string | null | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	rel?: MaybeSignal<string | null | undefined>;
	target?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
}

export interface AreaHTMLAttributes<T extends Element = HTMLAreaElement> extends HTMLAttributes<T> {
	alt?: MaybeSignal<string | null | undefined>;
	coords?: MaybeSignal<string | null | undefined>;
	download?: MaybeSignal<string | boolean | null | undefined>;
	href?: MaybeSignal<string | null | undefined>;
	ping?: MaybeSignal<string | null | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	rel?: MaybeSignal<string | null | undefined>;
	shape?: MaybeSignal<string | null | undefined>;
	target?: MaybeSignal<string | null | undefined>;
}

export interface BaseHTMLAttributes<T extends Element = HTMLBaseElement> extends HTMLAttributes<T> {
	href?: MaybeSignal<string | null | undefined>;
	target?: MaybeSignal<string | null | undefined>;
}

export interface ButtonHTMLAttributes<T extends Element = HTMLButtonElement> extends HTMLAttributes<T> {
	disabled?: MaybeSignal<boolean | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	formAction?: MaybeSignal<string | null | undefined>;
	formEncType?: MaybeSignal<string | null | undefined>;
	formMethod?: MaybeSignal<string | null | undefined>;
	formNoValidate?: MaybeSignal<boolean | undefined>;
	formTarget?: MaybeSignal<string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	popoverTarget?: MaybeSignal<string | null | undefined>;
	popoverTargetAction?: MaybeSignal<'hide' | 'show' | 'toggle' | null | undefined>;
	type?: MaybeSignal<'submit' | 'reset' | 'button' | null | undefined>;
	value?: MaybeSignal<string | number | null | undefined>;
}

export interface CanvasHTMLAttributes<T extends Element = HTMLCanvasElement> extends HTMLAttributes<T> {
	height?: MaybeSignal<number | string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface ColHTMLAttributes<T extends Element = HTMLTableColElement> extends HTMLAttributes<T> {
	span?: MaybeSignal<number | string | null | undefined>;
}

export interface DataHTMLAttributes<T extends Element = HTMLDataElement> extends HTMLAttributes<T> {
	value?: MaybeSignal<string | number | null | undefined>;
}

export interface DetailsHTMLAttributes<T extends Element = HTMLDetailsElement> extends HTMLAttributes<T> {
	name?: MaybeSignal<string | null | undefined>;
	open?: MaybeSignal<boolean | undefined>;
}

export interface DialogHTMLAttributes<T extends Element = HTMLDialogElement> extends HTMLAttributes<T> {
	open?: MaybeSignal<boolean | undefined>;
}

export interface EmbedHTMLAttributes<T extends Element = HTMLEmbedElement> extends HTMLAttributes<T> {
	height?: MaybeSignal<number | string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface FieldSetHTMLAttributes<T extends Element = HTMLFieldSetElement> extends HTMLAttributes<T> {
	disabled?: MaybeSignal<boolean | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
}

export interface FormHTMLAttributes<T extends Element = HTMLFormElement> extends HTMLAttributes<T> {
	acceptCharset?: MaybeSignal<string | null | undefined>;
	action?: MaybeSignal<string | null | undefined>;
	autoComplete?: MaybeSignal<string | null | undefined>;
	encType?: MaybeSignal<string | null | undefined>;
	method?: MaybeSignal<string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	noValidate?: MaybeSignal<boolean | undefined>;
	rel?: MaybeSignal<string | null | undefined>;
	target?: MaybeSignal<string | null | undefined>;
}

export interface IframeHTMLAttributes<T extends Element = HTMLIFrameElement> extends HTMLAttributes<T> {
	allow?: MaybeSignal<string | null | undefined>;
	allowFullScreen?: MaybeSignal<boolean | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	loading?: MaybeSignal<'eager' | 'lazy' | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	sandbox?: MaybeSignal<string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	srcDoc?: MaybeSignal<string | null | undefined>;
	srcdoc?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface ImgHTMLAttributes<T extends Element = HTMLImageElement> extends HTMLAttributes<T> {
	alt?: MaybeSignal<string | null | undefined>;
	crossOrigin?: MaybeSignal<'anonymous' | 'use-credentials' | '' | null | undefined>;
	decoding?: MaybeSignal<'async' | 'auto' | 'sync' | null | undefined>;
	fetchPriority?: MaybeSignal<'high' | 'low' | 'auto' | null | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	isMap?: MaybeSignal<boolean | undefined>;
	loading?: MaybeSignal<'eager' | 'lazy' | null | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	sizes?: MaybeSignal<string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	srcSet?: MaybeSignal<string | null | undefined>;
	useMap?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface InputHTMLAttributes<T extends Element = HTMLInputElement> extends HTMLAttributes<T> {
	accept?: MaybeSignal<string | null | undefined>;
	alt?: MaybeSignal<string | null | undefined>;
	autoComplete?: MaybeSignal<string | null | undefined>;
	capture?: MaybeSignal<boolean | 'user' | 'environment' | null | undefined>;
	checked?: MaybeSignal<boolean | undefined>;
	defaultChecked?: MaybeSignal<boolean | undefined>;
	defaultValue?: MaybeSignal<string | number | null | undefined>;
	disabled?: MaybeSignal<boolean | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	formAction?: MaybeSignal<string | null | undefined>;
	formEncType?: MaybeSignal<string | null | undefined>;
	formMethod?: MaybeSignal<string | null | undefined>;
	formNoValidate?: MaybeSignal<boolean | undefined>;
	formTarget?: MaybeSignal<string | null | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	indeterminate?: MaybeSignal<boolean | undefined>;
	list?: MaybeSignal<string | null | undefined>;
	max?: MaybeSignal<number | string | null | undefined>;
	maxLength?: MaybeSignal<number | string | null | undefined>;
	min?: MaybeSignal<number | string | null | undefined>;
	minLength?: MaybeSignal<number | string | null | undefined>;
	multiple?: MaybeSignal<boolean | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	pattern?: MaybeSignal<string | null | undefined>;
	placeholder?: MaybeSignal<string | null | undefined>;
	popoverTarget?: MaybeSignal<string | null | undefined>;
	popoverTargetAction?: MaybeSignal<'hide' | 'show' | 'toggle' | null | undefined>;
	readOnly?: MaybeSignal<boolean | undefined>;
	readonly?: MaybeSignal<boolean | undefined>;
	required?: MaybeSignal<boolean | undefined>;
	size?: MaybeSignal<number | string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	step?: MaybeSignal<number | string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
	value?: MaybeSignal<string | number | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface LabelHTMLAttributes<T extends Element = HTMLLabelElement> extends HTMLAttributes<T> {
	for?: MaybeSignal<string | null | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	htmlFor?: MaybeSignal<string | null | undefined>;
}

export interface ListItemHTMLAttributes<T extends Element = HTMLLIElement> extends HTMLAttributes<T> {
	value?: MaybeSignal<number | string | null | undefined>;
}

export interface LinkHTMLAttributes<T extends Element = HTMLLinkElement> extends HTMLAttributes<T> {
	as?: MaybeSignal<string | null | undefined>;
	crossOrigin?: MaybeSignal<'anonymous' | 'use-credentials' | '' | null | undefined>;
	disabled?: MaybeSignal<boolean | undefined>;
	fetchPriority?: MaybeSignal<'high' | 'low' | 'auto' | null | undefined>;
	href?: MaybeSignal<string | null | undefined>;
	hrefLang?: MaybeSignal<string | null | undefined>;
	integrity?: MaybeSignal<string | null | undefined>;
	media?: MaybeSignal<string | null | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	rel?: MaybeSignal<string | null | undefined>;
	sizes?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
}

export interface MediaHTMLAttributes<T extends Element = HTMLMediaElement> extends HTMLAttributes<T> {
	autoPlay?: MaybeSignal<boolean | undefined>;
	autoplay?: MaybeSignal<boolean | undefined>;
	controls?: MaybeSignal<boolean | undefined>;
	crossOrigin?: MaybeSignal<'anonymous' | 'use-credentials' | '' | null | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	loop?: MaybeSignal<boolean | undefined>;
	muted?: MaybeSignal<boolean | undefined>;
	playsInline?: MaybeSignal<boolean | undefined>;
	poster?: MaybeSignal<string | null | undefined>;
	preload?: MaybeSignal<'none' | 'metadata' | 'auto' | '' | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface MetaHTMLAttributes<T extends Element = HTMLMetaElement> extends HTMLAttributes<T> {
	charset?: MaybeSignal<string | null | undefined>;
	content?: MaybeSignal<string | null | undefined>;
	'http-equiv'?: MaybeSignal<string | null | undefined>;
	media?: MaybeSignal<string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
}

export interface MeterHTMLAttributes<T extends Element = HTMLMeterElement> extends HTMLAttributes<T> {
	form?: MaybeSignal<string | null | undefined>;
	high?: MaybeSignal<number | string | null | undefined>;
	low?: MaybeSignal<number | string | null | undefined>;
	max?: MaybeSignal<number | string | null | undefined>;
	min?: MaybeSignal<number | string | null | undefined>;
	optimum?: MaybeSignal<number | string | null | undefined>;
	value?: MaybeSignal<number | string | null | undefined>;
}

export interface ModHTMLAttributes<T extends Element = HTMLModElement> extends HTMLAttributes<T> {
	cite?: MaybeSignal<string | null | undefined>;
	dateTime?: MaybeSignal<string | null | undefined>;
	datetime?: MaybeSignal<string | null | undefined>;
}

export interface ObjectHTMLAttributes<T extends Element = HTMLObjectElement> extends HTMLAttributes<T> {
	data?: MaybeSignal<string | null | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface OrderedListHTMLAttributes<T extends Element = HTMLOListElement> extends HTMLAttributes<T> {
	reversed?: MaybeSignal<boolean | undefined>;
	start?: MaybeSignal<number | string | null | undefined>;
	type?: MaybeSignal<'1' | 'a' | 'A' | 'i' | 'I' | null | undefined>;
}

export interface OptGroupHTMLAttributes<T extends Element = HTMLOptGroupElement> extends HTMLAttributes<T> {
	disabled?: MaybeSignal<boolean | undefined>;
	label?: MaybeSignal<string | null | undefined>;
}

export interface OptionHTMLAttributes<T extends Element = HTMLOptionElement> extends HTMLAttributes<T> {
	disabled?: MaybeSignal<boolean | undefined>;
	label?: MaybeSignal<string | null | undefined>;
	selected?: MaybeSignal<boolean | undefined>;
	value?: MaybeSignal<string | number | null | undefined>;
}

export interface OutputHTMLAttributes<T extends Element = HTMLOutputElement> extends HTMLAttributes<T> {
	for?: MaybeSignal<string | null | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	htmlFor?: MaybeSignal<string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
}

export interface ProgressHTMLAttributes<T extends Element = HTMLProgressElement> extends HTMLAttributes<T> {
	max?: MaybeSignal<number | string | null | undefined>;
	value?: MaybeSignal<number | string | null | undefined>;
}

export interface QuoteHTMLAttributes<T extends Element = HTMLQuoteElement> extends HTMLAttributes<T> {
	cite?: MaybeSignal<string | null | undefined>;
}

export interface ScriptHTMLAttributes<T extends Element = HTMLScriptElement> extends HTMLAttributes<T> {
	async?: MaybeSignal<boolean | undefined>;
	crossOrigin?: MaybeSignal<'anonymous' | 'use-credentials' | '' | null | undefined>;
	defer?: MaybeSignal<boolean | undefined>;
	fetchPriority?: MaybeSignal<'high' | 'low' | 'auto' | null | undefined>;
	integrity?: MaybeSignal<string | null | undefined>;
	noModule?: MaybeSignal<boolean | undefined>;
	nomodule?: MaybeSignal<boolean | undefined>;
	referrerPolicy?: MaybeSignal<string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
}

export interface SelectHTMLAttributes<T extends Element = HTMLSelectElement> extends HTMLAttributes<T> {
	autoComplete?: MaybeSignal<string | null | undefined>;
	defaultValue?: MaybeSignal<string | number | null | undefined>;
	disabled?: MaybeSignal<boolean | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	multiple?: MaybeSignal<boolean | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	required?: MaybeSignal<boolean | undefined>;
	size?: MaybeSignal<number | string | null | undefined>;
	value?: MaybeSignal<string | number | null | undefined>;
}

export interface SourceHTMLAttributes<T extends Element = HTMLSourceElement> extends HTMLAttributes<T> {
	height?: MaybeSignal<number | string | null | undefined>;
	media?: MaybeSignal<string | null | undefined>;
	sizes?: MaybeSignal<string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	srcSet?: MaybeSignal<string | null | undefined>;
	type?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
}

export interface StyleHTMLAttributes<T extends Element = HTMLStyleElement> extends HTMLAttributes<T> {
	media?: MaybeSignal<string | null | undefined>;
}

export interface TableCellHTMLAttributes<T extends Element = HTMLTableCellElement> extends HTMLAttributes<T> {
	abbr?: MaybeSignal<string | null | undefined>;
	colSpan?: MaybeSignal<number | string | null | undefined>;
	headers?: MaybeSignal<string | null | undefined>;
	rowSpan?: MaybeSignal<number | string | null | undefined>;
	scope?: MaybeSignal<'row' | 'col' | 'rowgroup' | 'colgroup' | null | undefined>;
}

export interface TextAreaHTMLAttributes<T extends Element = HTMLTextAreaElement> extends HTMLAttributes<T> {
	autoComplete?: MaybeSignal<string | null | undefined>;
	cols?: MaybeSignal<number | string | null | undefined>;
	defaultValue?: MaybeSignal<string | number | null | undefined>;
	disabled?: MaybeSignal<boolean | undefined>;
	form?: MaybeSignal<string | null | undefined>;
	maxLength?: MaybeSignal<number | string | null | undefined>;
	minLength?: MaybeSignal<number | string | null | undefined>;
	name?: MaybeSignal<string | null | undefined>;
	placeholder?: MaybeSignal<string | null | undefined>;
	readOnly?: MaybeSignal<boolean | undefined>;
	readonly?: MaybeSignal<boolean | undefined>;
	required?: MaybeSignal<boolean | undefined>;
	rows?: MaybeSignal<number | string | null | undefined>;
	value?: MaybeSignal<string | number | null | undefined>;
	wrap?: MaybeSignal<'hard' | 'soft' | 'off' | null | undefined>;
}

export interface TimeHTMLAttributes<T extends Element = HTMLTimeElement> extends HTMLAttributes<T> {
	dateTime?: MaybeSignal<string | null | undefined>;
	datetime?: MaybeSignal<string | null | undefined>;
}

export interface TrackHTMLAttributes<T extends Element = HTMLTrackElement> extends HTMLAttributes<T> {
	default?: MaybeSignal<boolean | undefined>;
	kind?: MaybeSignal<'subtitles' | 'captions' | 'descriptions' | 'chapters' | 'metadata' | null | undefined>;
	label?: MaybeSignal<string | null | undefined>;
	src?: MaybeSignal<string | null | undefined>;
	srcLang?: MaybeSignal<string | null | undefined>;
	srclang?: MaybeSignal<string | null | undefined>;
}

export interface SVGAttributes<T extends Element = SVGElement> extends HTMLAttributes<T> {
	'clip-path'?: MaybeSignal<string | null | undefined>;
	'clip-rule'?: MaybeSignal<string | null | undefined>;
	cx?: MaybeSignal<number | string | null | undefined>;
	cy?: MaybeSignal<number | string | null | undefined>;
	d?: MaybeSignal<string | null | undefined>;
	'dominant-baseline'?: MaybeSignal<string | null | undefined>;
	fill?: MaybeSignal<string | null | undefined>;
	'fill-opacity'?: MaybeSignal<number | string | null | undefined>;
	'fill-rule'?: MaybeSignal<'nonzero' | 'evenodd' | 'inherit' | null | undefined>;
	filter?: MaybeSignal<string | null | undefined>;
	'font-family'?: MaybeSignal<string | null | undefined>;
	'font-size'?: MaybeSignal<number | string | null | undefined>;
	'font-weight'?: MaybeSignal<number | string | null | undefined>;
	gradientTransform?: MaybeSignal<string | null | undefined>;
	gradientUnits?: MaybeSignal<string | null | undefined>;
	height?: MaybeSignal<number | string | null | undefined>;
	href?: MaybeSignal<string | null | undefined>;
	mask?: MaybeSignal<string | null | undefined>;
	offset?: MaybeSignal<number | string | null | undefined>;
	opacity?: MaybeSignal<number | string | null | undefined>;
	patternUnits?: MaybeSignal<string | null | undefined>;
	points?: MaybeSignal<string | null | undefined>;
	preserveAspectRatio?: MaybeSignal<string | null | undefined>;
	r?: MaybeSignal<number | string | null | undefined>;
	rx?: MaybeSignal<number | string | null | undefined>;
	ry?: MaybeSignal<number | string | null | undefined>;
	'stop-color'?: MaybeSignal<string | null | undefined>;
	'stop-opacity'?: MaybeSignal<number | string | null | undefined>;
	stroke?: MaybeSignal<string | null | undefined>;
	'stroke-dasharray'?: MaybeSignal<string | number | null | undefined>;
	'stroke-dashoffset'?: MaybeSignal<string | number | null | undefined>;
	'stroke-linecap'?: MaybeSignal<'butt' | 'round' | 'square' | 'inherit' | null | undefined>;
	'stroke-linejoin'?: MaybeSignal<'miter' | 'round' | 'bevel' | 'inherit' | null | undefined>;
	'stroke-opacity'?: MaybeSignal<number | string | null | undefined>;
	'stroke-width'?: MaybeSignal<number | string | null | undefined>;
	'text-anchor'?: MaybeSignal<'start' | 'middle' | 'end' | 'inherit' | null | undefined>;
	transform?: MaybeSignal<string | null | undefined>;
	viewBox?: MaybeSignal<string | null | undefined>;
	width?: MaybeSignal<number | string | null | undefined>;
	x?: MaybeSignal<number | string | null | undefined>;
	x1?: MaybeSignal<number | string | null | undefined>;
	x2?: MaybeSignal<number | string | null | undefined>;
	xmlns?: MaybeSignal<string | null | undefined>;
	y?: MaybeSignal<number | string | null | undefined>;
	y1?: MaybeSignal<number | string | null | undefined>;
	y2?: MaybeSignal<number | string | null | undefined>;
	[svgAttr: string]: unknown;
}

export interface MathMLAttributes<T extends Element = MathMLElement> extends HTMLAttributes<T> {
	display?: MaybeSignal<'block' | 'inline' | null | undefined>;
	displaystyle?: MaybeSignal<boolean | 'true' | 'false' | null | undefined>;
	mathvariant?: MaybeSignal<string | null | undefined>;
	stretchy?: MaybeSignal<boolean | 'true' | 'false' | null | undefined>;
	xmlns?: MaybeSignal<string | null | undefined>;
	[mathAttr: string]: unknown;
}

interface SpecificHTMLTagAttributes {
	a: AnchorHTMLAttributes;
	area: AreaHTMLAttributes;
	audio: MediaHTMLAttributes<HTMLAudioElement>;
	base: BaseHTMLAttributes;
	blockquote: QuoteHTMLAttributes;
	button: ButtonHTMLAttributes;
	canvas: CanvasHTMLAttributes;
	col: ColHTMLAttributes;
	colgroup: ColHTMLAttributes;
	data: DataHTMLAttributes;
	del: ModHTMLAttributes;
	details: DetailsHTMLAttributes;
	dialog: DialogHTMLAttributes;
	embed: EmbedHTMLAttributes;
	fieldset: FieldSetHTMLAttributes;
	form: FormHTMLAttributes;
	iframe: IframeHTMLAttributes;
	img: ImgHTMLAttributes;
	input: InputHTMLAttributes;
	ins: ModHTMLAttributes;
	label: LabelHTMLAttributes;
	li: ListItemHTMLAttributes;
	link: LinkHTMLAttributes;
	meta: MetaHTMLAttributes;
	meter: MeterHTMLAttributes;
	object: ObjectHTMLAttributes;
	ol: OrderedListHTMLAttributes;
	optgroup: OptGroupHTMLAttributes;
	option: OptionHTMLAttributes;
	output: OutputHTMLAttributes;
	progress: ProgressHTMLAttributes;
	q: QuoteHTMLAttributes;
	script: ScriptHTMLAttributes;
	select: SelectHTMLAttributes;
	source: SourceHTMLAttributes;
	style: StyleHTMLAttributes;
	td: TableCellHTMLAttributes;
	textarea: TextAreaHTMLAttributes;
	th: TableCellHTMLAttributes;
	time: TimeHTMLAttributes;
	track: TrackHTMLAttributes;
	video: MediaHTMLAttributes<HTMLVideoElement>;
}

type HTMLIntrinsicElements = {
	[K in keyof HTMLElementTagNameMap]: K extends keyof SpecificHTMLTagAttributes ? SpecificHTMLTagAttributes[K] : HTMLAttributes<HTMLElementTagNameMap[K]>;
};

type SVGIntrinsicElements = {
	[K in Exclude<keyof SVGElementTagNameMap, keyof HTMLElementTagNameMap>]: SVGAttributes<SVGElementTagNameMap[K]>;
};

type MathMLIntrinsicElements = {
	[K in Exclude<keyof MathMLElementTagNameMap, keyof HTMLElementTagNameMap>]: MathMLAttributes<MathMLElementTagNameMap[K]>;
};

export namespace JSX {
	export type Element = KelvaNode;

	export interface ElementChildrenAttribute {
		children: Record<string, never>;
	}

	export interface IntrinsicAttributes {
		key?: string | number | bigint | null | undefined;
	}

	export type LibraryManagedAttributes<C, P> = typeof asyncComponentBrand extends keyof C
		? C[typeof asyncComponentBrand] extends readonly [infer InputProps] | undefined
			? Readonly<InputProps>
			: P
		: P;

	export type IntrinsicElements = HTMLIntrinsicElements & SVGIntrinsicElements & MathMLIntrinsicElements;
}
