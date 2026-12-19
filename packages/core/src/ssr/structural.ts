import type { KbpFrameView, KbpScopeView, KelvaRuntime } from '../loader';
import type { ComponentScope } from '../scope';
import type { KelvaNode } from '../types';

import { computeLis, renderInto } from '../render';
import { activateScope, createScope, disposeScope } from '../scope';
import { findOwnerScopeId, getKelvaRuntime } from './runtime';

export type KeyedKey = string | number;

export interface KeyedListBlock<T = unknown> {
	readonly kind: 'keyed';
	readonly items: readonly T[];
	readonly getKey: (item: T, index: number) => KeyedKey;
	readonly renderItem: (item: T, index: number) => Node | KelvaNode;
	readonly updateItem?: (el: Element, item: T, index: number) => void;
}

export interface StructuralReconcileHelpers {
	readonly frame: KbpFrameView;
	readonly runtime: KelvaRuntime;
	readonly scopeId: number;
	readonly mountNodeId: number;
	readonly el: Element;
	readonly scope: unknown;
	readScope(scopeId: number): KbpScopeView | null;
	reconcileBlock: typeof reconcileBlock;
	reconcileKeyedList: typeof reconcileKeyedList;
}

export type StructuralBlockFn = (value: unknown, anchor: Element, helpers: StructuralReconcileHelpers) => KeyedListBlock | Node | KelvaNode | undefined;

const UNADOPTED = Symbol('kelva.unadoptedItem');

interface KeyedEntry {
	nodes: Node[];
	scope: ComponentScope | null;
	item: unknown;
	index: number;
}

const blockScopes = new WeakMap<Element, ComponentScope>();
const keyedStates = new WeakMap<Element, Map<KeyedKey | symbol, KeyedEntry>>();
const anchorGenerations = new WeakMap<Element, number>();

export function findStructuralAnchor(nodeId: number): Element | null {
	const b36 = nodeId.toString(36);
	return (
		document.getElementById(`_kv${b36}`) ??
		document.querySelector(`[data-kv-anchor="${b36}"]`) ??
		document.querySelector(`[data-kv-anchor="${nodeId}"]`) ??
		document.querySelector(`[data-kv="${b36}"]`)
	);
}

function findMountNodeId(anchor: Element): number {
	const mountEl = anchor.closest('[data-kv-mount]');
	const raw = mountEl?.getAttribute('data-kv-mount');
	if (raw === null || raw === undefined) {
		return -1;
	}
	const parsed = Number.parseInt(raw, 10);
	return Number.isNaN(parsed) ? -1 : parsed;
}

function isKeyedListBlock(value: unknown): value is KeyedListBlock {
	return (
		typeof value === 'object' &&
		value !== null &&
		(value as { kind?: unknown }).kind === 'keyed' &&
		Array.isArray((value as { items?: unknown }).items) &&
		typeof (value as { getKey?: unknown }).getKey === 'function' &&
		typeof (value as { renderItem?: unknown }).renderItem === 'function'
	);
}

function materializeNodes(rendered: Node | KelvaNode, enclosingEl: Element): { frag: DocumentFragment; nodes: Node[]; scope: ComponentScope | null; mountQueue: ComponentScope[] } {
	if (rendered instanceof DocumentFragment) {
		return { frag: rendered, nodes: Array.from(rendered.childNodes), scope: null, mountQueue: [] };
	}
	if (rendered instanceof Node) {
		const frag = document.createDocumentFragment();
		frag.appendChild(rendered);
		return { frag, nodes: [rendered], scope: null, mountQueue: [] };
	}
	const scope = createScope(null, false);
	const mountQueue: ComponentScope[] = [];
	const frag = document.createDocumentFragment();
	renderInto(rendered, frag, enclosingEl, null, scope, mountQueue);
	mountQueue.push(scope);
	return { frag, nodes: Array.from(frag.childNodes), scope, mountQueue };
}

function adoptExistingKeyedChildren(container: Element): Map<KeyedKey | symbol, KeyedEntry> {
	const map = new Map<KeyedKey | symbol, KeyedEntry>();
	let idx = 0;
	for (const child of Array.from(container.children)) {
		const rawKey = child.getAttribute('data-kv-key');
		if (rawKey !== null) {
			const parsedKey: KeyedKey = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/.test(rawKey) && Number.isFinite(Number(rawKey)) ? Number(rawKey) : rawKey;
			const targetKey: KeyedKey | symbol = map.has(parsedKey) ? Symbol(rawKey) : parsedKey;
			map.set(targetKey, { nodes: [child], scope: null, item: UNADOPTED, index: idx });
			idx += 1;
		}
	}
	return map;
}

function disposeEntry(entry: KeyedEntry, runtime: KelvaRuntime | undefined): void {
	if (entry.scope !== null) {
		disposeScope(entry.scope);
	}
	for (const node of entry.nodes) {
		if (runtime !== undefined && typeof runtime.disposeMountsIn === 'function' && node instanceof Element) {
			runtime.disposeMountsIn(node);
		}
		node.parentNode?.removeChild(node);
	}
}

export function reconcileKeyedList<T>(
	container: Element,
	items: readonly T[],
	getKey: (item: T, index: number) => KeyedKey,
	renderItem: (item: T, index: number) => Node | KelvaNode,
	beforeNode: Node | null = null,
	updateItem?: (el: Element, item: T, index: number) => void,
): void {
	const runtime = getKelvaRuntime();
	let prevMap = keyedStates.get(container);
	if (prevMap === undefined) {
		prevMap = adoptExistingKeyedChildren(container);
	}

	const keys: Array<KeyedKey | symbol> = new Array<KeyedKey | symbol>(items.length);
	const nextKeySet = new Set<KeyedKey | symbol>();
	for (let i = 0; i < items.length; i += 1) {
		const rawKey = getKey(items[i] as T, i);
		let resolvedKey: KeyedKey | symbol = rawKey;
		if (!prevMap.has(resolvedKey) && typeof rawKey === 'string') {
			const asNum = Number(rawKey);
			if (Number.isFinite(asNum) && String(asNum) === rawKey && prevMap.has(asNum)) {
				resolvedKey = asNum;
			}
		} else if (!prevMap.has(resolvedKey) && typeof rawKey === 'number' && prevMap.has(String(rawKey))) {
			resolvedKey = String(rawKey);
		}
		if (nextKeySet.has(resolvedKey)) {
			resolvedKey = Symbol(String(rawKey));
		}
		keys[i] = resolvedKey;
		nextKeySet.add(resolvedKey);
	}

	for (const [key, entry] of prevMap) {
		if (!nextKeySet.has(key)) {
			disposeEntry(entry, runtime);
		}
	}

	const entries: KeyedEntry[] = new Array<KeyedEntry>(items.length);
	const oldIndices: number[] = new Array<number>(items.length);
	const pendingMounts: Array<{ queue: ComponentScope[]; nodes: Node[] }> = [];
	const needsInsert = new Uint8Array(items.length);

	for (let i = 0; i < items.length; i += 1) {
		const key = keys[i] as KeyedKey | symbol;
		const item = items[i] as T;
		const prev = prevMap.get(key);

		if (prev === undefined) {
			const materialized = materializeNodes(renderItem(item, i), container);
			const entry: KeyedEntry = { nodes: materialized.nodes, scope: materialized.scope, item, index: i };
			entries[i] = entry;
			oldIndices[i] = -1;
			needsInsert[i] = 1;
			pendingMounts.push({ queue: materialized.mountQueue, nodes: entry.nodes });
			continue;
		}

		const itemChanged = prev.item === UNADOPTED || !Object.is(prev.item, item);
		if (itemChanged) {
			if (updateItem !== undefined && prev.nodes.length === 1 && prev.nodes[0] instanceof Element) {
				oldIndices[i] = prev.index;
				updateItem(prev.nodes[0], item, i);
				prev.item = item;
				prev.index = i;
				entries[i] = prev;
			} else {
				const materialized = materializeNodes(renderItem(item, i), container);
				const firstOld = prev.nodes[0];
				if (firstOld !== undefined && firstOld.parentNode === container) {
					container.insertBefore(materialized.frag, firstOld);
				} else {
					needsInsert[i] = 1;
				}
				disposeEntry(prev, runtime);
				const entry: KeyedEntry = { nodes: materialized.nodes, scope: materialized.scope, item, index: i };
				entries[i] = entry;
				oldIndices[i] = prev.index;
				pendingMounts.push({ queue: materialized.mountQueue, nodes: entry.nodes });
			}
			continue;
		}

		oldIndices[i] = prev.index;
		prev.item = item;
		prev.index = i;
		entries[i] = prev;
	}

	const inLis = computeLis(oldIndices);
	const nextMap = new Map<KeyedKey | symbol, KeyedEntry>();
	let cursor: Node | null = beforeNode;

	for (let i = items.length - 1; i >= 0; i -= 1) {
		const entry = entries[i] as KeyedEntry;
		const mustMove = needsInsert[i] === 1 || inLis[i] === 0;
		for (let n = entry.nodes.length - 1; n >= 0; n -= 1) {
			const node = entry.nodes[n];
			if (node === undefined) {
				continue;
			}
			if (mustMove || node.parentNode !== container || node.nextSibling !== cursor) {
				if (node.parentNode !== container || node.nextSibling !== cursor) {
					container.insertBefore(node, cursor);
				}
			}
			cursor = node;
		}
		nextMap.set(keys[i] as KeyedKey | symbol, entry);
	}

	keyedStates.set(container, nextMap);

	for (const pending of pendingMounts) {
		for (const scope of pending.queue) {
			activateScope(scope, container);
		}
		if (runtime !== undefined) {
			for (const node of pending.nodes) {
				if (node instanceof Element) {
					runtime.activateMounts(node);
				}
			}
		}
	}
}

export function reconcileBlock(anchor: Element, next: KeyedListBlock | Node | KelvaNode): void {
	const prevScope = blockScopes.get(anchor);
	if (prevScope !== undefined) {
		disposeScope(prevScope);
		blockScopes.delete(anchor);
	}

	if (isKeyedListBlock(next)) {
		reconcileKeyedList(anchor, next.items, next.getKey, next.renderItem, null, next.updateItem);
		return;
	}

	const runtime = getKelvaRuntime();
	const prevKeyed = keyedStates.get(anchor);
	if (prevKeyed !== undefined) {
		for (const entry of prevKeyed.values()) {
			disposeEntry(entry, runtime);
		}
		keyedStates.delete(anchor);
	}

	runtime?.disposeMountsIn?.(anchor, false);
	anchor.replaceChildren();

	if (next === null || next === undefined || typeof next === 'boolean') {
		return;
	}

	const { frag, scope, mountQueue } = materializeNodes(next, anchor);
	anchor.appendChild(frag);
	if (scope !== null) {
		blockScopes.set(anchor, scope);
	}
	for (const childScope of mountQueue) {
		activateScope(childScope, anchor);
	}
	runtime?.activateMounts(anchor);
}

export function installStructuralReconciler(runtime?: KelvaRuntime): void {
	const rt = runtime ?? getKelvaRuntime();
	if (rt === undefined) {
		return;
	}
	const handler = (anchorNodeId: number, blockSym: string, value: unknown, frame: KbpFrameView, sigId?: number): void => {
		const anchor = findStructuralAnchor(anchorNodeId);
		if (anchor === null || !anchor.isConnected) {
			return;
		}
		const generation = (anchorGenerations.get(anchor) ?? 0) + 1;
		anchorGenerations.set(anchor, generation);
		const scopeId = sigId !== undefined ? (findOwnerScopeId(frame, sigId) ?? (frame.frameId << 16) | 0) : (frame.frameId << 16) | 0;
		const mountNodeId = findMountNodeId(anchor);
		void rt
			.resolveSymbol(blockSym)
			.then((resolved) => {
				if (anchorGenerations.get(anchor) !== generation || !anchor.isConnected || typeof resolved !== 'function') {
					return;
				}
				const result = (resolved as StructuralBlockFn)(value, anchor, {
					frame,
					runtime: rt,
					scopeId,
					mountNodeId,
					el: anchor,
					scope: mountNodeId >= 0 ? rt.scopes.get(mountNodeId) : undefined,
					readScope: rt.readScope,
					reconcileBlock,
					reconcileKeyedList,
				});
				if (result !== undefined) {
					reconcileBlock(anchor, result);
				}
			})
			.catch((err: unknown) => {
				console.error(`Kelva structural block "${blockSym}" failed:`, err);
			});
	};
	if (typeof rt.onStructuralBlock === 'function') {
		rt.onStructuralBlock(handler);
	} else {
		rt._b = handler;
	}
}
