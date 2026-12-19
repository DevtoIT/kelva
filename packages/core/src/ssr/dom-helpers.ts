import type { HandlerContext } from '../loader';

export function resolveRef(ctx: { readonly el?: Element | null; readonly mountNodeId?: number } | undefined, refName: string, userId: string | null): Element | null {
	if (typeof document === 'undefined') {
		return null;
	}
	if (userId) {
		return document.getElementById(userId);
	}
	const mountNodeId = typeof ctx?.mountNodeId === 'number' ? ctx.mountNodeId : -1;
	const root = (mountNodeId >= 0 ? document.getElementById(`_kv${(mountNodeId >>> 0).toString(36)}`) : null) ?? ctx?.el ?? null;
	if (root === null || root === undefined) {
		return null;
	}
	if (root.getAttribute('data-kv-ref') === refName) {
		return root;
	}
	const escaped = refName.replace(/["\\]/g, '\\$&');
	return root.querySelector(`[data-kv-ref="${escaped}"]`);
}

export function ensureMountScope(ctx: Pick<HandlerContext, 'mountNodeId' | 'runtime'>): Record<string, unknown> {
	if (ctx.mountNodeId < 0) {
		return Object.create(null) as Record<string, unknown>;
	}
	let box = ctx.runtime.scopes.get(ctx.mountNodeId);
	if (box === undefined || box === null || typeof box !== 'object') {
		box = Object.create(null);
		ctx.runtime.scopes.set(ctx.mountNodeId, box);
	}
	return box as Record<string, unknown>;
}

export function resolveMountLocal(el: Element | null | undefined, mountScope: Record<string, unknown>, name: string): unknown {
	if (name in mountScope) {
		return mountScope[name];
	}
	if (el !== null && el !== undefined) {
		const escaped = name.replace(/["\\]/g, '\\$&');
		const refEl = el.getAttribute('data-kv-ref') === name ? el : el.querySelector(`[data-kv-ref="${escaped}"]`);
		if (refEl !== null) {
			const refBox = { value: refEl };
			mountScope[name] = refBox;
			return refBox;
		}
	}
	return undefined;
}
