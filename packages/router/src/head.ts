import type { AnyRouteDefinition, DocumentHead, DocumentLink, DocumentMeta, ResolvedDocumentHead, RouteMatch, RouterLocation } from './types';

import { joinBase } from './url';

const HEAD_ATTR = 'data-kv-head';
const STREAM_HEAD_ATTR = 'data-kv-stream-head';

export interface StreamHeadMeta {
	readonly title?: string;
	readonly description?: string | null;
	readonly lang?: string | null;
	readonly canonical?: string | null;
	readonly meta?: readonly (readonly [string, string] | Readonly<Record<string, string | undefined>>)[];
	readonly links?: readonly Readonly<Record<string, string | undefined>>[];
}

const STYLESHEET_PRELOAD_TIMEOUT_MS = 2000;

export function escapeAttrSelectorValue(value: string): string {
	return value.replace(/["\\]/g, '\\$&');
}

function buildLocationUrl(location: RouterLocation, base: string): URL {
	const href = joinBase(location.href, base);
	if (typeof window !== 'undefined' && window.location !== undefined) {
		try {
			return new URL(href, window.location.href);
		} catch {
			// Fall back to synthetic origin if window.location.href cannot serve as URL base.
		}
	}
	return new URL(href, 'http://kelva.local');
}

function getMetaDedupeKey(meta: DocumentMeta): string | null {
	if (meta.key !== undefined && meta.key !== '') {
		return `key:${meta.key}`;
	}
	if (meta.name !== undefined && meta.name !== '') {
		return `name:${meta.name}`;
	}
	if (meta.property !== undefined && meta.property !== '') {
		return `property:${meta.property}`;
	}
	if (meta.httpEquiv !== undefined && meta.httpEquiv !== '') {
		return `httpEquiv:${meta.httpEquiv}`;
	}
	return null;
}

function getLinkDedupeKey(link: DocumentLink): string | null {
	if (link.key !== undefined && link.key !== '') {
		return `key:${link.key}`;
	}
	if (link.rel === 'canonical') {
		return 'rel:canonical';
	}
	if (link.rel !== undefined || link.href !== undefined) {
		return `rel:${link.rel ?? ''}\0href:${link.href ?? ''}`;
	}
	return null;
}

function prependUnique<T>(entries: readonly T[] | undefined, existing: T[], seen: Set<string>, getKey: (entry: T) => string | null): T[] {
	if (entries === undefined || entries.length === 0) {
		return existing;
	}
	const added: T[] = [];
	for (const entry of entries) {
		const dedupeKey = getKey(entry);
		if (dedupeKey !== null) {
			if (seen.has(dedupeKey)) {
				continue;
			}
			seen.add(dedupeKey);
		}
		added.push(entry);
	}
	return added.length > 0 ? [...added, ...existing] : existing;
}

function syncElementAttributes(el: Element, tag: 'meta' | 'link', entry: Readonly<Record<string, string | undefined>>): void {
	const desired = new Map<string, string>();
	desired.set(HEAD_ATTR, '1');
	for (const [attr, value] of Object.entries(entry)) {
		if (value === undefined || attr === 'key') {
			continue;
		}
		desired.set(tag === 'meta' && attr === 'httpEquiv' ? 'http-equiv' : attr, value);
	}
	for (let i = el.attributes.length - 1; i >= 0; i -= 1) {
		const attr = el.attributes[i];
		if (attr !== undefined && !desired.has(attr.name)) {
			el.removeAttribute(attr.name);
		}
	}
	for (const [name, value] of desired) {
		if (el.getAttribute(name) !== value) {
			el.setAttribute(name, value);
		}
	}
}

function syncHeadGroup<T extends Readonly<Record<string, string | undefined>>>(
	docHead: HTMLHeadElement,
	tag: 'meta' | 'link',
	entries: readonly T[],
	getKey: (entry: T) => string | null,
	managed: Map<string, Element>,
	nextKeys: Set<string>,
): void {
	for (let i = 0; i < entries.length; i += 1) {
		const entry = entries[i];
		if (entry === undefined) {
			continue;
		}
		const baseKey = getKey(entry) ?? `idx:${i}`;
		const key = `${tag}:${baseKey}`;
		nextKeys.add(key);

		const existing = managed.get(key);
		if (existing?.isConnected && existing.tagName.toLowerCase() === tag) {
			syncElementAttributes(existing, tag, entry);
			continue;
		}
		const el = document.createElement(tag);
		syncElementAttributes(el, tag, entry);
		docHead.appendChild(el);
		managed.set(key, el);
	}
}

export function resolveDocumentHead(
	matches: readonly RouteMatch[],
	params: Readonly<Record<string, string>>,
	location: RouterLocation,
	base: string,
	getHead: (route: AnyRouteDefinition) => DocumentHead | undefined,
): ResolvedDocumentHead {
	let title = '';
	let meta: DocumentMeta[] = [];
	let links: DocumentLink[] = [];

	if (matches.length === 0) {
		return { title, meta, links };
	}

	const url = buildLocationUrl(location, base);
	const seenMetaKeys = new Set<string>();
	const seenLinkKeys = new Set<string>();

	for (let i = matches.length - 1; i >= 0; i -= 1) {
		const match = matches[i];
		if (match === undefined) {
			continue;
		}
		const headExport = getHead(match.route);
		if (headExport === undefined) {
			continue;
		}

		const isFn = typeof headExport === 'function';
		const value = isFn ? headExport({ head: { title, meta, links }, params, url, location }) : headExport;

		if (value.title !== undefined) {
			if (isFn) {
				title = value.title;
			} else if (value.title.includes('%title%')) {
				if (title !== '') {
					title = value.title.replaceAll('%title%', () => title);
				}
			} else if (title === '') {
				title = value.title;
			}
		}

		const routeMeta = value.description !== undefined && value.description !== '' ? [...(value.meta ?? []), { name: 'description', content: value.description }] : value.meta;
		const routeLinks = value.canonical !== undefined && value.canonical !== '' ? [...(value.links ?? []), { rel: 'canonical', href: value.canonical }] : value.links;

		meta = prependUnique(routeMeta, meta, seenMetaKeys, getMetaDedupeKey);
		links = prependUnique(routeLinks, links, seenLinkKeys, getLinkDedupeKey);
	}

	return { title, meta, links };
}

export function applyDocumentHead(head: ResolvedDocumentHead, initialTitle: string, managed: Map<string, Element>): void {
	if (typeof document === 'undefined') {
		return;
	}
	const nextTitle = head.title !== '' ? head.title : initialTitle;
	if (document.title !== nextTitle) {
		document.title = nextTitle;
	}

	const docHead = document.head;
	if (docHead === null) {
		return;
	}

	const nextKeys = new Set<string>();
	syncHeadGroup(docHead, 'meta', head.meta, getMetaDedupeKey, managed, nextKeys);
	syncHeadGroup(docHead, 'link', head.links, getLinkDedupeKey, managed, nextKeys);

	for (const [key, el] of managed) {
		if (!nextKeys.has(key)) {
			el.remove();
			managed.delete(key);
		}
	}
}

export function cleanupDocumentHead(initialTitle: string, managed: Map<string, Element>): void {
	if (typeof document !== 'undefined') {
		document.title = initialTitle;
	}
	for (const el of managed.values()) {
		el.remove();
	}
	managed.clear();
}

function syncStreamMetaTag(docHead: HTMLHeadElement, keyAttr: 'name' | 'property' | 'http-equiv', keyValue: string, content: string, activeElements: Set<Element>): void {
	const selector = `meta[${keyAttr}="${escapeAttrSelectorValue(keyValue)}"]`;
	let el = docHead.querySelector(selector);
	if (el === null) {
		el = document.createElement('meta');
		el.setAttribute(keyAttr, keyValue);
		el.setAttribute(STREAM_HEAD_ATTR, '1');
		docHead.appendChild(el);
	}
	el.setAttribute('content', content);
	activeElements.add(el);
}

export function preloadStreamStylesheets(headMeta: StreamHeadMeta | null, timeoutMs = STYLESHEET_PRELOAD_TIMEOUT_MS): Promise<void> {
	if (typeof document === 'undefined' || document.head === null || headMeta === null || !Array.isArray(headMeta.links)) {
		return Promise.resolve();
	}
	const docHead = document.head;
	const pending: Array<Promise<void>> = [];

	for (const entry of headMeta.links) {
		if (entry === null || typeof entry !== 'object') {
			continue;
		}
		const rel = entry.rel;
		const href = entry.href;
		if (rel !== 'stylesheet' || typeof href !== 'string' || href.length === 0) {
			continue;
		}
		const selector = `link[rel="stylesheet"][href="${escapeAttrSelectorValue(href)}"]`;
		if (docHead.querySelector(selector) !== null) {
			continue;
		}
		const el = document.createElement('link');
		el.setAttribute(STREAM_HEAD_ATTR, '1');
		for (const [attr, value] of Object.entries(entry)) {
			if (typeof value === 'string' && attr !== 'key') {
				el.setAttribute(attr, value);
			}
		}
		pending.push(
			new Promise<void>((resolve) => {
				const finish = (): void => {
					el.removeEventListener('load', finish);
					el.removeEventListener('error', finish);
					resolve();
				};
				el.addEventListener('load', finish, { once: true });
				el.addEventListener('error', finish, { once: true });
			}),
		);
		docHead.appendChild(el);
	}

	if (pending.length === 0) {
		return Promise.resolve();
	}

	return new Promise<void>((resolve) => {
		let done = false;
		const finish = (): void => {
			if (!done) {
				done = true;
				clearTimeout(timer);
				resolve();
			}
		};
		const timer = setTimeout(finish, timeoutMs);
		void Promise.all(pending).then(finish);
	});
}

export function applyStreamHead(headMeta: StreamHeadMeta | null, fallbackTitle: string | null): void {
	if (typeof document === 'undefined') {
		return;
	}
	const title = headMeta?.title !== undefined && headMeta.title.length > 0 ? headMeta.title : fallbackTitle;
	if (title !== null && title.length > 0) {
		document.title = title;
	}
	const docHead = document.head;
	if (docHead === null) {
		return;
	}
	if (headMeta === null) {
		for (const stale of docHead.querySelectorAll(`[${STREAM_HEAD_ATTR}="1"]`)) {
			stale.remove();
		}
		return;
	}
	if (typeof headMeta.lang === 'string' && headMeta.lang.length > 0 && document.documentElement !== null && document.documentElement.lang !== headMeta.lang) {
		document.documentElement.lang = headMeta.lang;
	}

	const activeElements = new Set<Element>();

	const descEl = docHead.querySelector('meta[name="description"]');
	if (typeof headMeta.description === 'string' && headMeta.description.length > 0) {
		syncStreamMetaTag(docHead, 'name', 'description', headMeta.description, activeElements);
	} else if (descEl !== null) {
		descEl.remove();
	}

	if ('canonical' in headMeta) {
		const canonEl = docHead.querySelector('link[rel="canonical"]');
		if (typeof headMeta.canonical === 'string' && headMeta.canonical.length > 0) {
			const el = canonEl ?? document.createElement('link');
			if (canonEl === null) {
				el.setAttribute('rel', 'canonical');
				el.setAttribute(STREAM_HEAD_ATTR, '1');
				docHead.appendChild(el);
			}
			el.setAttribute('href', headMeta.canonical);
			activeElements.add(el);
		} else if (canonEl?.hasAttribute(STREAM_HEAD_ATTR)) {
			canonEl.remove();
		}
	}

	if (Array.isArray(headMeta.meta)) {
		for (const item of headMeta.meta) {
			if (Array.isArray(item)) {
				const key = item[0];
				const content = item[1];
				if (typeof key === 'string' && key.length > 0 && typeof content === 'string') {
					syncStreamMetaTag(docHead, 'name', key, content, activeElements);
				}
				continue;
			}
			if (item !== null && typeof item === 'object') {
				const content = item.content;
				if (typeof content !== 'string') {
					continue;
				}
				if (typeof item.name === 'string' && item.name.length > 0) {
					syncStreamMetaTag(docHead, 'name', item.name, content, activeElements);
				} else if (typeof item.property === 'string' && item.property.length > 0) {
					syncStreamMetaTag(docHead, 'property', item.property, content, activeElements);
				} else if (typeof item.httpEquiv === 'string' && item.httpEquiv.length > 0) {
					syncStreamMetaTag(docHead, 'http-equiv', item.httpEquiv, content, activeElements);
				}
			}
		}
	}

	if (Array.isArray(headMeta.links)) {
		for (const entry of headMeta.links) {
			if (entry === null || typeof entry !== 'object') {
				continue;
			}
			const rel = entry.rel;
			const href = entry.href;
			if (typeof rel !== 'string' || rel.length === 0 || typeof href !== 'string' || href.length === 0) {
				continue;
			}
			const selector = `link[rel="${escapeAttrSelectorValue(rel)}"][href="${escapeAttrSelectorValue(href)}"]`;
			let el = docHead.querySelector(selector);
			const isNew = el === null;
			if (el === null) {
				el = document.createElement('link');
				el.setAttribute(STREAM_HEAD_ATTR, '1');
			}
			for (const [attr, value] of Object.entries(entry)) {
				if (typeof value === 'string' && attr !== 'key' && el.getAttribute(attr) !== value) {
					el.setAttribute(attr, value);
				}
			}
			if (isNew) {
				docHead.appendChild(el);
			}
			activeElements.add(el);
		}
	}

	for (const stale of docHead.querySelectorAll(`[${STREAM_HEAD_ATTR}="1"]`)) {
		if (!activeElements.has(stale)) {
			stale.remove();
		}
	}
}
