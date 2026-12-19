interface DocumentWithViewTransition {
	startViewTransition?(callback: () => void | Promise<void>): { readonly updateCallbackDone?: Promise<void> };
}

export function runWithViewTransition(enabled: boolean, update: () => void): Promise<void> | void {
	if (!enabled || typeof document === 'undefined') {
		update();
		return;
	}
	const start = (document as unknown as DocumentWithViewTransition).startViewTransition;
	if (typeof start !== 'function') {
		update();
		return;
	}
	if (typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
		update();
		return;
	}
	const transition = start.call(document, update);
	return transition?.updateCallbackDone?.catch(() => undefined);
}
