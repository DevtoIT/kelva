import type { ComponentScope } from './scope';
import type { ReadonlySignal, Signal } from './signal';
import type { AsyncBoundaryProps, Component, ErrorBoundaryProps, KelvaElement, KelvaNode, LazyComponent, PortalProps } from './types';

import { activateScope, addScopeCleanup, createScope, disposeScope, runWithScope, runWithScopeOnly } from './scope';
import { computed, createEffect, isSignal, runWithCleanupRegistrar, untracked } from './signal';
import { toTrustedHtml } from './trusted-types';
import { AsyncBoundary, ELEMENT_TYPE, ErrorBoundary, Fragment, isKelvaElement, isLazyComponent, isTrustedHtml, LAZY_COMPONENT_KEY, Portal } from './types';

export { toTrustedHtml };

export const LAZY_EVENT_FLAGS = Symbol.for('kelva.lazyEventFlags');

const SVG_NS = 'http://www.w3.org/2000/svg';
const MATHML_NS = 'http://www.w3.org/1998/Math/MathML';

type FallbackSource = KelvaNode | (() => KelvaNode) | null;
type ErrorBoundaryCatcher = { readonly kind: 'error-boundary'; readonly handle: (err: unknown) => void; readonly parent: ErrorCatcher };
type ErrorCatcher =
	ErrorBoundaryCatcher | { readonly kind: 'async-boundary'; readonly fallback: KelvaNode | ((error: unknown) => KelvaNode); readonly parent: ErrorCatcher } | null;

let activeFallback: FallbackSource = null;
let activeErrorCatcher: ErrorCatcher = null;

function withBoundaryContext<T>(fallback: FallbackSource, catcher: ErrorCatcher, fn: () => T): T {
	const prevFallback = activeFallback;
	const prevCatcher = activeErrorCatcher;
	activeFallback = fallback;
	activeErrorCatcher = catcher;
	try {
		return fn();
	} finally {
		activeFallback = prevFallback;
		activeErrorCatcher = prevCatcher;
	}
}

function findErrorBoundaryCatcher(catcher: ErrorCatcher): ErrorBoundaryCatcher | null {
	let cursor = catcher;
	while (cursor !== null) {
		if (cursor.kind === 'error-boundary') {
			return cursor;
		}
		cursor = cursor.parent;
	}
	return null;
}

const HTML_ATTR_ALIASES: Record<string, string> = {
	acceptCharset: 'accept-charset',
	allowFullScreen: 'allowfullscreen',
	autoComplete: 'autocomplete',
	autoFocus: 'autofocus',
	autoPlay: 'autoplay',
	colSpan: 'colspan',
	contentEditable: 'contenteditable',
	crossOrigin: 'crossorigin',
	dateTime: 'datetime',
	encType: 'enctype',
	enterKeyHint: 'enterkeyhint',
	fetchPriority: 'fetchpriority',
	formAction: 'formaction',
	formEncType: 'formenctype',
	formMethod: 'formmethod',
	formNoValidate: 'formnovalidate',
	formTarget: 'formtarget',
	hrefLang: 'hreflang',
	htmlFor: 'for',
	inputMode: 'inputmode',
	isMap: 'ismap',
	maxLength: 'maxlength',
	minLength: 'minlength',
	noModule: 'nomodule',
	noValidate: 'novalidate',
	playsInline: 'playsinline',
	popoverTarget: 'popovertarget',
	popoverTargetAction: 'popovertargetaction',
	readOnly: 'readonly',
	referrerPolicy: 'referrerpolicy',
	rowSpan: 'rowspan',
	spellCheck: 'spellcheck',
	srcDoc: 'srcdoc',
	srcLang: 'srclang',
	srcSet: 'srcset',
	tabIndex: 'tabindex',
	useMap: 'usemap',
};

function isPrimitiveNode(value: unknown): value is string | number | bigint | boolean | null | undefined {
	return value === null || value === undefined || typeof value === 'string' || typeof value === 'number' || typeof value === 'bigint' || typeof value === 'boolean';
}

function primitiveToText(value: string | number | bigint | boolean | null | undefined): string {
	return value === null || value === undefined || typeof value === 'boolean' ? '' : String(value);
}

interface ParsedEventProp {
	readonly eventName: string;
	readonly flags: number;
}

function parseEventProp(name: string): ParsedEventProp | null {
	if (name.length <= 3) {
		return null;
	}
	const c2 = name.charCodeAt(2);
	if (name.charCodeAt(0) !== 111 || name.charCodeAt(1) !== 110 || c2 < 65 || c2 > 90) {
		return null;
	}
	const dollarIdx = name.indexOf('$', 3);
	if (dollarIdx < 3) {
		return null;
	}
	const eventName = name.slice(2, dollarIdx).toLowerCase();
	if (dollarIdx === name.length - 1) {
		return { eventName, flags: 0 };
	}
	let flags = 0;
	const parts = name.slice(dollarIdx + 1).split('$');
	for (let i = 0; i < parts.length; i += 1) {
		const mod = parts[i];
		if (mod === 'prevent') {
			flags |= 1;
		} else if (mod === 'stop') {
			flags |= 2;
		} else if (mod === 'self') {
			flags |= 4;
		} else {
			return null;
		}
	}
	return { eventName, flags };
}

function isStringBooleanAttr(attrName: string): boolean {
	return attrName.startsWith('aria-') || attrName.startsWith('data-') || attrName === 'draggable' || attrName === 'spellcheck' || attrName === 'contenteditable';
}

const BOOL_DOM_PROPS = new Set(['checked', 'selected', 'indeterminate', 'defaultChecked']);

function setStyleProp(style: CSSStyleDeclaration, key: string, value: unknown): void {
	const empty = value === null || value === undefined || value === '';
	if (key.startsWith('--') || key.includes('-')) {
		if (empty) {
			style.removeProperty(key);
		} else {
			style.setProperty(key, String(value));
		}
	} else {
		(style as unknown as Record<string, string>)[key] = empty ? '' : String(value);
	}
}

function applyStyle(el: Element, value: unknown, prevStyle: Record<string, unknown> | null): Record<string, unknown> | null {
	if (value === null || value === undefined || value === false) {
		el.removeAttribute('style');
		return null;
	}
	if (typeof value === 'string') {
		el.setAttribute('style', value);
		return null;
	}
	if (typeof value === 'object') {
		const style = (el as HTMLElement | SVGElement | MathMLElement).style;
		const nextStyle = value as Record<string, unknown>;
		if (prevStyle !== null) {
			for (const key in prevStyle) {
				if (!(key in nextStyle) || nextStyle[key] === null || nextStyle[key] === undefined) {
					setStyleProp(style, key, null);
				}
			}
		}
		for (const key in nextStyle) {
			setStyleProp(style, key, nextStyle[key]);
		}
		return nextStyle;
	}
	return prevStyle;
}

function applyProp(el: Element, name: string, value: unknown, isForeignNs: boolean): void {
	if (name === 'class' || name === 'className') {
		if (value === null || value === undefined || value === false || value === '') {
			el.removeAttribute('class');
		} else {
			el.setAttribute('class', String(value));
		}
		return;
	}

	if (!isForeignNs) {
		if (name === 'value' && 'value' in el) {
			const nextStr = value === null || value === undefined ? '' : String(value);
			if ((el as HTMLInputElement).value !== nextStr) {
				(el as HTMLInputElement).value = nextStr;
			}
			return;
		}
		if (name === 'defaultValue' && 'defaultValue' in el) {
			(el as HTMLInputElement).defaultValue = value === null || value === undefined ? '' : String(value);
			return;
		}
		if (BOOL_DOM_PROPS.has(name) && name in el) {
			(el as unknown as Record<string, boolean>)[name] = Boolean(value);
			return;
		}
	}

	const attrName = isForeignNs ? name : (HTML_ATTR_ALIASES[name] ?? name);
	if (value === null || value === undefined) {
		el.removeAttribute(attrName);
		return;
	}
	if (typeof value === 'boolean') {
		if (isStringBooleanAttr(attrName)) {
			el.setAttribute(attrName, String(value));
		} else {
			el.toggleAttribute(attrName, value);
		}
		return;
	}
	el.setAttribute(attrName, String(value));
}

function bindProps(el: Element, props: Record<string, unknown>, scope: ComponentScope, isForeignNs: boolean): void {
	for (const name in props) {
		if (name === 'children' || name === 'key') {
			continue;
		}
		const value = props[name];

		if (name === 'ref') {
			if (isSignal(value)) {
				const refSignal = value as Signal<Element | null>;
				const bindRef = (): (() => void) => {
					refSignal.value = el;
					return () => {
						if (refSignal.peek() === el) {
							refSignal.value = null;
						}
					};
				};
				if (scope.mounted) {
					addScopeCleanup(scope, bindRef());
				} else {
					scope.mountHooks.unshift(bindRef);
				}
			}
			continue;
		}

		const parsedEvent = parseEventProp(name);
		if (parsedEvent !== null) {
			if (typeof value === 'function') {
				const fnFlags = ((value as unknown as Record<symbol, unknown>)[LAZY_EVENT_FLAGS] as number | undefined) ?? 0;
				const flags = parsedEvent.flags | fnFlags;
				const rawHandler = value as EventListener;
				const listener: EventListener =
					flags === 0
						? rawHandler
						: (ev: Event) => {
								if (flags & 4 && ev.target !== el) {
									return;
								}
								if (flags & 1) {
									ev.preventDefault();
								}
								if (flags & 2) {
									ev.stopPropagation();
								}
								rawHandler(ev);
							};
				el.addEventListener(parsedEvent.eventName, listener);
				addScopeCleanup(scope, () => el.removeEventListener(parsedEvent.eventName, listener));
			}
			continue;
		}

		if (typeof value === 'function') {
			if (/^on[A-Za-z]/.test(name)) {
				console.warn(`Kelva: event prop "${name}" on <${el.tagName.toLowerCase()}> is missing the "$" suffix; use "${name}$".`);
				continue;
			}
			if (value.length > 0) {
				continue;
			}
		}

		const reactiveValue = isSignal(value) ? value : typeof value === 'function' ? computed(value as () => unknown) : null;

		if (name === 'style') {
			if (reactiveValue !== null) {
				let prevStyle = applyStyle(el, reactiveValue.peek(), null);
				const unsub = reactiveValue.subscribe((next) => {
					if (!scope.disposed) {
						prevStyle = applyStyle(el, next, prevStyle);
					}
				});
				addScopeCleanup(scope, unsub);
			} else {
				applyStyle(el, value, null);
			}
			continue;
		}

		if (reactiveValue !== null) {
			applyProp(el, name, reactiveValue.peek(), isForeignNs);
			const unsub = reactiveValue.subscribe((next) => {
				if (!scope.disposed) {
					applyProp(el, name, next, isForeignNs);
				}
			});
			addScopeCleanup(scope, unsub);
			continue;
		}

		applyProp(el, name, value, isForeignNs);
	}
}

function clearBetween(start: Node, end: Node): void {
	const parent = start.parentNode;
	if (parent === null) {
		return;
	}
	let cursor = start.nextSibling;
	while (cursor !== null && cursor !== end) {
		const next = cursor.nextSibling;
		parent.removeChild(cursor);
		cursor = next;
	}
}

function removeMarkerRange(start: Node, end: Node): void {
	clearBetween(start, end);
	start.parentNode?.removeChild(start);
	end.parentNode?.removeChild(end);
}

function flushMountQueue(queue: ComponentScope[], fallbackRootEl: Element): void {
	for (const scope of queue) {
		activateScope(scope, fallbackRootEl);
	}
}

function renderTrustedHtml(html: string, target: Node, ns: string | null): void {
	if (html.length === 0) {
		return;
	}
	const trusted = toTrustedHtml(html);
	if (ns === null) {
		const tpl = document.createElement('template');
		tpl.innerHTML = trusted;
		target.appendChild(tpl.content);
		return;
	}
	const wrapper = document.createElementNS(ns, ns === SVG_NS ? 'svg' : 'math');
	wrapper.innerHTML = trusted;
	while (wrapper.firstChild !== null) {
		target.appendChild(wrapper.firstChild);
	}
}

type CsrKey = string | number | bigint;

interface KeyedSlotItem {
	nodes: Node[];
	scope: ComponentScope;
	element: KelvaElement;
	index: number;
}

function normalizeKeyedElements(value: unknown): readonly KelvaElement[] | null {
	if (!Array.isArray(value) || value.length === 0) {
		return null;
	}
	let hasHoles = false;
	let elemCount = 0;
	for (let i = 0; i < value.length; i += 1) {
		const item = value[i];
		if (item === null || item === undefined || typeof item === 'boolean') {
			hasHoles = true;
			continue;
		}
		if (!isKelvaElement(item) || item.key === null || item.key === undefined) {
			return null;
		}
		elemCount += 1;
	}
	if (elemCount === 0) {
		return null;
	}
	if (!hasHoles) {
		return value as readonly KelvaElement[];
	}
	const filtered: KelvaElement[] = [];
	for (let i = 0; i < value.length; i += 1) {
		const item = value[i];
		if (isKelvaElement(item)) {
			filtered.push(item);
		}
	}
	return filtered;
}

function isEmptyPlaceholderArray(value: unknown): boolean {
	if (!Array.isArray(value)) {
		return false;
	}
	for (let i = 0; i < value.length; i += 1) {
		const item = value[i];
		if (item !== null && item !== undefined && typeof item !== 'boolean') {
			return false;
		}
	}
	return true;
}

function shallowEqualElement(a: KelvaElement, b: KelvaElement): boolean {
	if (a === b) {
		return true;
	}
	if (a.type !== b.type) {
		return false;
	}
	const pa = a.props;
	const pb = b.props;
	if (pa === pb) {
		return true;
	}
	let countA = 0;
	for (const k in pa) {
		countA += 1;
		if (!(k in pb) || !Object.is(pa[k], pb[k])) {
			return false;
		}
	}
	let countB = 0;
	for (const _ in pb) {
		countB += 1;
	}
	return countA === countB;
}

export function computeLis(seq: readonly number[]): Uint8Array {
	const n = seq.length;
	const inLis = new Uint8Array(n);
	const tails: number[] = [];
	const prev = new Int32Array(n).fill(-1);
	for (let i = 0; i < n; i += 1) {
		const v = seq[i] as number;
		if (v < 0) {
			continue;
		}
		let lo = 0;
		let hi = tails.length;
		while (lo < hi) {
			const mid = (lo + hi) >>> 1;
			if ((seq[tails[mid] as number] as number) < v) {
				lo = mid + 1;
			} else {
				hi = mid;
			}
		}
		if (lo > 0) {
			prev[i] = tails[lo - 1] as number;
		}
		tails[lo] = i;
	}
	let cur = tails.length > 0 ? (tails[tails.length - 1] as number) : -1;
	while (cur >= 0) {
		inLis[cur] = 1;
		cur = prev[cur] as number;
	}
	return inLis;
}

function createReactiveSlot(
	target: Node,
	enclosingEl: Element,
	ns: string | null,
	scope: ComponentScope,
	mountQueue: ComponentScope[],
	markerlessText: boolean,
): { init(initial: KelvaNode): void; update(next: KelvaNode): void; dispose(): void } {
	let startMarker: Comment | null = null;
	let endMarker: Comment | null = null;
	let fastTextNode: Text | null = null;
	let branchScope: ComponentScope | null = null;
	let keyedMap: Map<CsrKey | symbol, KeyedSlotItem> | null = null;
	const slotFallback = activeFallback;
	const slotErrorCatcher = activeErrorCatcher;

	const disposeBranch = (): void => {
		if (keyedMap !== null) {
			for (const entry of keyedMap.values()) {
				disposeScope(entry.scope);
			}
			keyedMap = null;
		}
		if (branchScope !== null) {
			disposeScope(branchScope);
			branchScope = null;
		}
	};

	const renderKeyedItem = (el: KelvaElement, index: number, queue: ComponentScope[]): { readonly item: KeyedSlotItem; readonly frag: DocumentFragment } => {
		const itemScope = createScope(scope, false);
		const frag = document.createDocumentFragment();
		renderInto(el, frag, enclosingEl, ns, itemScope, queue);
		queue.push(itemScope);
		return { item: { nodes: Array.from(frag.childNodes), scope: itemScope, element: el, index }, frag };
	};

	const renderKeyedInitial = (items: readonly KelvaElement[], container: Node, queue: ComponentScope[]): void => {
		const map = new Map<CsrKey | symbol, KeyedSlotItem>();
		for (let i = 0; i < items.length; i += 1) {
			const el = items[i] as KelvaElement;
			const rawKey = el.key as CsrKey;
			const key: CsrKey | symbol = map.has(rawKey) ? Symbol(String(rawKey)) : rawKey;
			const { item, frag } = renderKeyedItem(el, i, queue);
			container.appendChild(frag);
			map.set(key, item);
		}
		keyedMap = map;
	};

	const reconcileKeyed = (parent: Node, items: readonly KelvaElement[]): void => {
		const prevMap = keyedMap as Map<CsrKey | symbol, KeyedSlotItem>;
		const keys: Array<CsrKey | symbol> = new Array<CsrKey | symbol>(items.length);
		const nextKeySet = new Set<CsrKey | symbol>();
		for (let i = 0; i < items.length; i += 1) {
			const rawKey = (items[i] as KelvaElement).key as CsrKey;
			const resolvedKey: CsrKey | symbol = nextKeySet.has(rawKey) ? Symbol(String(rawKey)) : rawKey;
			keys[i] = resolvedKey;
			nextKeySet.add(resolvedKey);
		}

		for (const [k, entry] of prevMap) {
			if (!nextKeySet.has(k)) {
				disposeScope(entry.scope);
				for (const node of entry.nodes) {
					node.parentNode?.removeChild(node);
				}
			}
		}

		const entries: KeyedSlotItem[] = new Array<KeyedSlotItem>(items.length);
		const oldIndices: number[] = new Array<number>(items.length);
		const needsInsert = new Uint8Array(items.length);
		const updateQueue: ComponentScope[] = [];

		for (let i = 0; i < items.length; i += 1) {
			const key = keys[i] as CsrKey | symbol;
			const el = items[i] as KelvaElement;
			const prev = prevMap.get(key);

			if (prev === undefined) {
				entries[i] = renderKeyedItem(el, i, updateQueue).item;
				oldIndices[i] = -1;
				needsInsert[i] = 1;
				continue;
			}

			if (shallowEqualElement(prev.element, el)) {
				oldIndices[i] = prev.index;
				prev.element = el;
				prev.index = i;
				entries[i] = prev;
				continue;
			}

			const { item, frag } = renderKeyedItem(el, i, updateQueue);
			const firstOld = prev.nodes[0];
			if (firstOld !== undefined && firstOld.parentNode === parent) {
				parent.insertBefore(frag, firstOld);
			} else {
				needsInsert[i] = 1;
			}
			disposeScope(prev.scope);
			for (const oldNode of prev.nodes) {
				oldNode.parentNode?.removeChild(oldNode);
			}
			oldIndices[i] = prev.index;
			entries[i] = item;
		}

		const inLis = computeLis(oldIndices);
		const nextMap = new Map<CsrKey | symbol, KeyedSlotItem>();
		let cursor: Node | null = endMarker;

		for (let i = items.length - 1; i >= 0; i -= 1) {
			const entry = entries[i] as KeyedSlotItem;
			const mustMove = needsInsert[i] === 1 || inLis[i] === 0;
			for (let n = entry.nodes.length - 1; n >= 0; n -= 1) {
				const node = entry.nodes[n];
				if (node === undefined) {
					continue;
				}
				if (mustMove || node.parentNode !== parent || node.nextSibling !== cursor) {
					if (node.parentNode !== parent || node.nextSibling !== cursor) {
						parent.insertBefore(node, cursor);
					}
				}
				cursor = node;
			}
			nextMap.set(keys[i] as CsrKey | symbol, entry);
		}

		keyedMap = nextMap;
		if (updateQueue.length > 0) {
			flushMountQueue(updateQueue, enclosingEl);
		}
	};

	return {
		init(initial: KelvaNode): void {
			if (markerlessText && isPrimitiveNode(initial)) {
				fastTextNode = document.createTextNode(primitiveToText(initial));
				target.appendChild(fastTextNode);
				return;
			}
			startMarker = document.createComment('');
			endMarker = document.createComment('');
			target.appendChild(startMarker);
			if (isPrimitiveNode(initial)) {
				fastTextNode = document.createTextNode(primitiveToText(initial));
				target.appendChild(fastTextNode);
			} else {
				const keyedItems = normalizeKeyedElements(initial);
				runWithCleanupRegistrar(null, () => {
					if (keyedItems !== null) {
						renderKeyedInitial(keyedItems, target, mountQueue);
					} else {
						branchScope = createScope(scope, false);
						renderInto(initial, target, enclosingEl, ns, branchScope, mountQueue);
						mountQueue.push(branchScope);
					}
				});
			}
			target.appendChild(endMarker);
		},
		update(next: KelvaNode): void {
			if (scope.disposed) {
				return;
			}
			if (fastTextNode !== null && isPrimitiveNode(next)) {
				fastTextNode.data = primitiveToText(next);
				return;
			}
			if (startMarker === null) {
				const parent = fastTextNode?.parentNode ?? null;
				if (parent === null || fastTextNode === null) {
					return;
				}
				startMarker = document.createComment('');
				endMarker = document.createComment('');
				parent.insertBefore(startMarker, fastTextNode);
				parent.insertBefore(endMarker, fastTextNode);
				parent.removeChild(fastTextNode);
			}
			fastTextNode = null;
			if (endMarker === null) {
				return;
			}
			const parent = endMarker.parentNode;
			if (parent === null) {
				return;
			}
			withBoundaryContext(slotFallback, slotErrorCatcher, () => {
				const nextKeyed = normalizeKeyedElements(next);
				if (keyedMap !== null && (nextKeyed !== null || isEmptyPlaceholderArray(next))) {
					runWithCleanupRegistrar(null, () => {
						reconcileKeyed(parent, nextKeyed ?? []);
					});
					return;
				}
				disposeBranch();
				clearBetween(startMarker as Comment, endMarker as Comment);
				if (isPrimitiveNode(next)) {
					fastTextNode = document.createTextNode(primitiveToText(next));
					parent.insertBefore(fastTextNode, endMarker);
					return;
				}
				const updateQueue: ComponentScope[] = [];
				const frag = document.createDocumentFragment();
				runWithCleanupRegistrar(null, () => {
					if (nextKeyed !== null) {
						renderKeyedInitial(nextKeyed, frag, updateQueue);
					} else {
						branchScope = createScope(scope, false);
						renderInto(next, frag, enclosingEl, ns, branchScope, updateQueue);
						updateQueue.push(branchScope);
					}
				});
				parent.insertBefore(frag, endMarker);
				flushMountQueue(updateQueue, enclosingEl);
			});
		},
		dispose(): void {
			disposeBranch();
			if (startMarker !== null && endMarker !== null) {
				removeMarkerRange(startMarker, endMarker);
			} else {
				fastTextNode?.parentNode?.removeChild(fastTextNode);
			}
		},
	};
}

function bindEffectSlot(
	slot: { init(initial: KelvaNode): void; update(next: KelvaNode): void; dispose(): void },
	read: () => KelvaNode,
	scope: ComponentScope,
	errorBoundary: ErrorBoundaryCatcher | null,
): void {
	let isInitial = true;
	const stop = createEffect(() => {
		if (scope.disposed) {
			return;
		}
		let nextValue: KelvaNode;
		try {
			nextValue = read();
		} catch (err: unknown) {
			if (!isInitial && errorBoundary !== null) {
				errorBoundary.handle(err);
				return;
			}
			throw err;
		}
		untracked(() => {
			try {
				if (isInitial) {
					slot.init(nextValue);
					isInitial = false;
				} else {
					slot.update(nextValue);
				}
			} catch (err: unknown) {
				if (!isInitial && errorBoundary !== null) {
					errorBoundary.handle(err);
					return;
				}
				throw err;
			}
		});
	});
	addScopeCleanup(scope, () => {
		stop();
		slot.dispose();
	});
}

function renderSignalChild(sig: ReadonlySignal<KelvaNode>, target: Node, enclosingEl: Element, ns: string | null, scope: ComponentScope, mountQueue: ComponentScope[]): void {
	const slot = createReactiveSlot(target, enclosingEl, ns, scope, mountQueue, true);
	const errorBoundary = findErrorBoundaryCatcher(activeErrorCatcher);
	if (errorBoundary !== null) {
		bindEffectSlot(slot, () => sig.value, scope, errorBoundary);
		return;
	}
	slot.init(sig.peek());
	const unsub = sig.subscribe((next) => {
		slot.update(next);
	});
	addScopeCleanup(scope, () => {
		unsub();
		slot.dispose();
	});
}

function renderDynamicChild(fn: () => KelvaNode, target: Node, enclosingEl: Element, ns: string | null, scope: ComponentScope, mountQueue: ComponentScope[]): void {
	const slot = createReactiveSlot(target, enclosingEl, ns, scope, mountQueue, false);
	bindEffectSlot(slot, () => runWithScopeOnly(scope, fn), scope, findErrorBoundaryCatcher(activeErrorCatcher));
}

function renderLazyElement(
	lazyComp: LazyComponent<Record<string, unknown>>,
	props: Record<string, unknown>,
	key: KelvaElement['key'],
	target: Node,
	enclosingEl: Element,
	ns: string | null,
	scope: ComponentScope,
	mountQueue: ComponentScope[],
): void {
	const state = lazyComp[LAZY_COMPONENT_KEY];
	if (state.status === 'resolved' && state.resolved !== null) {
		renderInto({ $$typeof: ELEMENT_TYPE, type: state.resolved as (props: never) => KelvaNode, props, key }, target, enclosingEl, ns, scope, mountQueue);
		return;
	}

	const slot = createReactiveSlot(target, enclosingEl, ns, scope, mountQueue, false);
	const fallback = activeFallback;
	const errorCatcher = activeErrorCatcher;
	let fallbackScope: ComponentScope | null = null;
	const disposeFallbackScope = (): void => {
		if (fallbackScope !== null) {
			disposeScope(fallbackScope);
			fallbackScope = null;
		}
	};
	let fallbackNode: KelvaNode;
	if (typeof fallback === 'function') {
		fallbackScope = createScope(scope, false);
		try {
			fallbackNode = runWithScope(fallbackScope, () => untracked(fallback));
			slot.init(fallbackNode ?? null);
			mountQueue.push(fallbackScope);
		} catch (err: unknown) {
			disposeFallbackScope();
			throw err;
		}
	} else {
		fallbackNode = fallback;
		slot.init(fallbackNode ?? null);
	}

	let active = true;
	addScopeCleanup(scope, () => {
		active = false;
		disposeFallbackScope();
		slot.dispose();
	});

	void lazyComp
		.preload()
		.then((resolvedComp) => {
			if (!active || scope.disposed) {
				return;
			}
			disposeFallbackScope();
			withBoundaryContext(fallback, errorCatcher, () => {
				try {
					slot.update({ $$typeof: ELEMENT_TYPE, type: resolvedComp as (props: never) => KelvaNode, props, key });
				} catch (err: unknown) {
					const errorBoundary = findErrorBoundaryCatcher(errorCatcher);
					if (errorBoundary !== null) {
						errorBoundary.handle(err);
						return;
					}
					throw err;
				}
			});
		})
		.catch((err: unknown) => {
			if (!active || scope.disposed) {
				return;
			}
			disposeFallbackScope();
			if (errorCatcher !== null) {
				if (errorCatcher.kind === 'async-boundary') {
					const ef = errorCatcher.fallback;
					withBoundaryContext(fallback, errorCatcher.parent, () => {
						const errScope = typeof ef === 'function' ? createScope(scope, false) : null;
						try {
							const errNode = errScope !== null ? runWithScope(errScope, () => untracked(() => (ef as (error: unknown) => KelvaNode)(err))) : (ef as KelvaNode);
							slot.update(errNode);
							if (errScope !== null) {
								fallbackScope = errScope;
								activateScope(errScope, enclosingEl);
							}
						} catch (fallbackErr: unknown) {
							if (errScope !== null) {
								disposeScope(errScope);
							}
							const outerBoundary = findErrorBoundaryCatcher(errorCatcher.parent);
							if (outerBoundary !== null) {
								outerBoundary.handle(fallbackErr);
								return;
							}
							console.error('Kelva AsyncBoundary errorFallback threw:', fallbackErr);
						}
					});
					return;
				}
				errorCatcher.handle(err);
				return;
			}
			console.error('Kelva lazy() component failed to load:', err);
		});
}

function renderErrorBoundary(
	boundaryProps: ErrorBoundaryProps,
	target: Node,
	enclosingEl: Element,
	ns: string | null,
	parentScope: ComponentScope,
	mountQueue: ComponentScope[],
): void {
	const startMarker = document.createComment('');
	const endMarker = document.createComment('');
	target.appendChild(startMarker);
	target.appendChild(endMarker);

	const outerFallback = activeFallback;
	const outerCatcher = activeErrorCatcher;
	let branchScope: ComponentScope | null = null;
	let hasError = false;
	let isInitial = true;

	const disposeCurrentBranch = (): void => {
		if (branchScope !== null) {
			disposeScope(branchScope);
			branchScope = null;
		}
		clearBetween(startMarker, endMarker);
	};

	const reset = (): void => {
		if (parentScope.disposed || !hasError) {
			return;
		}
		hasError = false;
		mountChildren(false);
	};

	const mountFallback = (err: unknown, initial: boolean): void => {
		if (parentScope.disposed) {
			return;
		}
		hasError = true;
		disposeCurrentBranch();
		const parent = endMarker.parentNode;
		if (parent === null) {
			return;
		}
		const fbScope = createScope(parentScope, false);
		branchScope = fbScope;
		const localQueue: ComponentScope[] = [];
		const frag = document.createDocumentFragment();
		withBoundaryContext(outerFallback, outerCatcher, () => {
			try {
				const fbNode =
					typeof boundaryProps.fallback === 'function'
						? runWithScope(fbScope, () => untracked(() => (boundaryProps.fallback as (error: unknown, resetFn: () => void) => KelvaNode)(err, reset)))
						: boundaryProps.fallback;
				renderInto(fbNode, frag, enclosingEl, ns, fbScope, localQueue);
				localQueue.push(fbScope);
				parent.insertBefore(frag, endMarker);
				if (initial) {
					mountQueue.push(...localQueue);
				} else {
					flushMountQueue(localQueue, enclosingEl);
				}
			} catch (fallbackErr: unknown) {
				branchScope = null;
				disposeScope(fbScope);
				clearBetween(startMarker, endMarker);
				if (!initial) {
					const outerBoundary = findErrorBoundaryCatcher(outerCatcher);
					if (outerBoundary !== null) {
						outerBoundary.handle(fallbackErr);
						return;
					}
				}
				throw fallbackErr;
			}
		});
	};

	const selfCatcher: ErrorCatcher = {
		kind: 'error-boundary',
		parent: outerCatcher,
		handle(err: unknown): void {
			if (parentScope.disposed) {
				return;
			}
			mountFallback(err, isInitial);
		},
	};

	const mountChildren = (initial: boolean): void => {
		disposeCurrentBranch();
		const parent = endMarker.parentNode;
		if (parent === null) {
			return;
		}
		const childScope = createScope(parentScope, false);
		branchScope = childScope;
		const localQueue: ComponentScope[] = [];
		const frag = document.createDocumentFragment();
		withBoundaryContext(outerFallback, selfCatcher, () => {
			try {
				renderInto(boundaryProps.children ?? null, frag, enclosingEl, ns, childScope, localQueue);
				localQueue.push(childScope);
				parent.insertBefore(frag, endMarker);
				if (initial) {
					const flushGuard = createScope(childScope, false);
					flushGuard.mountHooks.push(() => {
						if (branchScope !== childScope) {
							return;
						}
						try {
							flushMountQueue(localQueue, enclosingEl);
						} catch (err: unknown) {
							selfCatcher.handle(err);
						}
					});
					mountQueue.push(flushGuard);
				} else {
					flushMountQueue(localQueue, enclosingEl);
				}
			} catch (err: unknown) {
				branchScope = null;
				disposeScope(childScope);
				mountFallback(err, initial);
			}
		});
	};

	addScopeCleanup(parentScope, () => {
		disposeCurrentBranch();
		removeMarkerRange(startMarker, endMarker);
	});
	mountChildren(true);
	isInitial = false;
}

function renderPortal(portalProps: PortalProps, scope: ComponentScope, mountQueue: ComponentScope[]): void {
	const portalTarget = resolveMountTarget(portalProps.target);
	const portalScope = createScope(scope, false);
	portalScope.rootEl = portalTarget;
	const portalNs = portalTarget.namespaceURI === SVG_NS ? SVG_NS : portalTarget.namespaceURI === MATHML_NS ? MATHML_NS : null;
	const portalStart = document.createComment('');
	const portalEnd = document.createComment('');
	const portalFrag = document.createDocumentFragment();
	const localQueue: ComponentScope[] = [];

	portalFrag.appendChild(portalStart);
	try {
		renderInto(portalProps.children ?? null, portalFrag, portalTarget, portalNs, portalScope, localQueue);
	} catch (err: unknown) {
		disposeScope(portalScope);
		throw err;
	}
	portalFrag.appendChild(portalEnd);
	portalTarget.appendChild(portalFrag);

	addScopeCleanup(portalScope, () => {
		removeMarkerRange(portalStart, portalEnd);
	});

	mountQueue.push(...localQueue, portalScope);
}

export function renderInto(node: KelvaNode, target: Node, enclosingEl: Element, ns: string | null, scope: ComponentScope, mountQueue: ComponentScope[]): void {
	if (node === null || node === undefined || typeof node === 'boolean') {
		return;
	}
	if (typeof node === 'string' || typeof node === 'number' || typeof node === 'bigint') {
		target.appendChild(document.createTextNode(String(node)));
		return;
	}
	if (isTrustedHtml(node)) {
		renderTrustedHtml(node.html, target, ns);
		return;
	}
	if (Array.isArray(node)) {
		for (const child of node) {
			renderInto(child, target, enclosingEl, ns, scope, mountQueue);
		}
		return;
	}
	if (isSignal(node)) {
		renderSignalChild(node as ReadonlySignal<KelvaNode>, target, enclosingEl, ns, scope, mountQueue);
		return;
	}
	if (typeof node === 'function') {
		renderDynamicChild(node, target, enclosingEl, ns, scope, mountQueue);
		return;
	}
	if (!isKelvaElement(node)) {
		return;
	}

	if (node.type === Fragment) {
		renderInto(node.props.children as KelvaNode, target, enclosingEl, ns, scope, mountQueue);
		return;
	}

	if (node.type === AsyncBoundary) {
		const boundaryProps = node.props as AsyncBoundaryProps;
		const nextCatcher: ErrorCatcher =
			boundaryProps.errorFallback !== undefined ? { kind: 'async-boundary', fallback: boundaryProps.errorFallback, parent: activeErrorCatcher } : activeErrorCatcher;
		withBoundaryContext(boundaryProps.fallback ?? null, nextCatcher, () => {
			renderInto(boundaryProps.children ?? null, target, enclosingEl, ns, scope, mountQueue);
		});
		return;
	}

	if (node.type === ErrorBoundary) {
		renderErrorBoundary(node.props as unknown as ErrorBoundaryProps, target, enclosingEl, ns, scope, mountQueue);
		return;
	}

	if (node.type === Portal) {
		renderPortal(node.props as unknown as PortalProps, scope, mountQueue);
		return;
	}

	if (isLazyComponent(node.type)) {
		renderLazyElement(node.type, node.props, node.key, target, enclosingEl, ns, scope, mountQueue);
		return;
	}

	if (typeof node.type === 'function') {
		const compScope = createScope(scope, true);
		const compFn = node.type as (props: Record<string, unknown>) => KelvaNode;
		const rendered = runWithScope(compScope, () => untracked(() => compFn(node.props)));
		const compFrag = document.createDocumentFragment();
		renderInto(rendered, compFrag, enclosingEl, ns, compScope, mountQueue);
		compScope.rootEl = compFrag.childNodes.length === 1 && compFrag.firstChild instanceof Element ? compFrag.firstChild : enclosingEl;
		target.appendChild(compFrag);
		mountQueue.push(compScope);
		return;
	}

	let elNs = ns;
	let childNs = ns;
	if (node.type === 'svg') {
		elNs = SVG_NS;
		childNs = SVG_NS;
	} else if (node.type === 'math') {
		elNs = MATHML_NS;
		childNs = MATHML_NS;
	} else if (ns === SVG_NS && node.type === 'foreignObject') {
		elNs = SVG_NS;
		childNs = null;
	}

	const el = elNs !== null ? document.createElementNS(elNs, node.type) : document.createElement(node.type);
	if (elNs === null && node.type === 'select') {
		if ('children' in node.props) {
			renderInto(node.props.children as KelvaNode, el, el, childNs, scope, mountQueue);
		}
		bindProps(el, node.props, scope, false);
	} else {
		bindProps(el, node.props, scope, elNs !== null);
		if ('children' in node.props) {
			renderInto(node.props.children as KelvaNode, el, el, childNs, scope, mountQueue);
		}
	}
	target.appendChild(el);
}

function resolveMountTarget(target: Element | string): Element {
	if (typeof target === 'string') {
		const matched = document.querySelector(target);
		if (matched === null) {
			throw new Error(`Mount target "${target}" did not match any element`);
		}
		return matched;
	}
	return target;
}

export function mount(Component: Component<Record<string, never>>, target: Element | string): () => void;
export function mount<Props extends object>(Component: Component<Props>, props: Props, target: Element | string): () => void;
export function mount<Props extends object>(Component: Component<Props>, propsOrTarget: Props | Element | string, maybeTarget?: Element | string): () => void {
	const hasProps = maybeTarget !== undefined;
	const props = (hasProps ? propsOrTarget : {}) as Props;
	const rootEl = resolveMountTarget((hasProps ? maybeTarget : propsOrTarget) as Element | string);
	const rootScope = createScope(null, true);
	const mountQueue: ComponentScope[] = [];
	const frag = document.createDocumentFragment();
	let rootNodes: Node[] = [];

	try {
		const rendered = runWithScope(rootScope, () => untracked(() => Component(props)));
		renderInto(rendered, frag, rootEl, null, rootScope, mountQueue);
		rootNodes = Array.from(frag.childNodes);
		rootScope.rootEl = rootNodes.length === 1 && rootNodes[0] instanceof Element ? rootNodes[0] : rootEl;
		mountQueue.push(rootScope);
		rootEl.appendChild(frag);
		flushMountQueue(mountQueue, rootEl);
	} catch (err) {
		disposeScope(rootScope);
		for (const node of rootNodes) {
			node.parentNode?.removeChild(node);
		}
		throw err;
	}

	return () => {
		try {
			disposeScope(rootScope);
		} finally {
			for (const node of rootNodes) {
				node.parentNode?.removeChild(node);
			}
		}
	};
}
