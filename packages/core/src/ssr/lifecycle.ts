import type { KbpFrameView, KelvaRuntime, SoftNavListener } from '../loader';
import type { Component } from '../types';
import type { MemoryCompactor } from './compactor';

import { toTrustedHtml } from '../trusted-types';
import { createMemoryCompactor } from './compactor';
import { getKelvaRuntime, scheduleIdle } from './runtime';

export { getKelvaRuntime, scheduleIdle } from './runtime';

const installedLifecycleRuntimes = new WeakSet<KelvaRuntime>();

interface KelvaExtGlobal {
	__KELVA_EXT__?: (runtime?: KelvaRuntime) => MemoryCompactor | null;
}

function scheduleTrigger(
	el: Element,
	trigger: string,
	run: () => void,
	visibleMap: WeakMap<Element, () => void>,
	triggerCancels: WeakMap<Element, () => void>,
	getVisibleObserver: () => IntersectionObserver | null,
	forIsland: boolean,
): void {
	if (trigger === '' || trigger === 'load') {
		run();
		return;
	}
	if (trigger === 'e' || trigger === 'interaction') {
		if (!forIsland) {
			return;
		}
		const onInteract = (): void => {
			cleanup();
			if (el.isConnected) {
				run();
			}
		};
		const cleanup = (): void => {
			triggerCancels.delete(el);
			el.removeEventListener('pointerdown', onInteract);
			el.removeEventListener('focusin', onInteract);
			el.removeEventListener('keydown', onInteract);
		};
		el.addEventListener('pointerdown', onInteract, { once: true, passive: true });
		el.addEventListener('focusin', onInteract, { once: true, passive: true });
		el.addEventListener('keydown', onInteract, { once: true, passive: true });
		triggerCancels.set(el, cleanup);
		return;
	}
	if (trigger === 'v' || trigger === 'visible') {
		const obs = getVisibleObserver();
		if (obs === null) {
			run();
			return;
		}
		visibleMap.set(el, run);
		obs.observe(el);
		return;
	}
	if (trigger === 'i' || trigger === 'idle') {
		const cancel = scheduleIdle(
			() => {
				triggerCancels.delete(el);
				if (el.isConnected) {
					run();
				}
			},
			{ timeout: 2000, fallbackDelay: 1 },
		);
		triggerCancels.set(el, cancel);
		return;
	}
	if (trigger.startsWith('m:') || trigger.startsWith('media:')) {
		const query = trigger.startsWith('m:') ? trigger.slice(2) : trigger.slice(6);
		if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
			run();
			return;
		}
		const mql = window.matchMedia(query);
		if (mql.matches) {
			run();
			return;
		}
		const onChange = (ev: MediaQueryListEvent): void => {
			if (ev.matches) {
				cleanup();
				if (el.isConnected) {
					run();
				}
			}
		};
		const cleanup = (): void => {
			triggerCancels.delete(el);
			mql.removeEventListener('change', onChange);
		};
		mql.addEventListener('change', onChange);
		triggerCancels.set(el, cleanup);
		return;
	}
	run();
}

function installLifecycleHooks(rt: KelvaRuntime): void {
	const navListeners = new Set<SoftNavListener>();
	const visibleCallbacks = new WeakMap<Element, () => void>();
	const triggerCancels = new WeakMap<Element, () => void>();
	let visibleObserver: IntersectionObserver | null = null;
	rt.softNavCount ??= 0;

	const getVisibleObserver = (): IntersectionObserver | null => {
		if (visibleObserver !== null) {
			return visibleObserver;
		}
		if (typeof IntersectionObserver !== 'function') {
			return null;
		}
		visibleObserver = new IntersectionObserver(
			(entries, obs) => {
				for (const entry of entries) {
					if (!entry.isIntersecting) {
						continue;
					}
					obs.unobserve(entry.target);
					const cb = visibleCallbacks.get(entry.target);
					if (cb !== undefined) {
						visibleCallbacks.delete(entry.target);
						cb();
					}
				}
			},
			{ rootMargin: '200px' },
		);
		return visibleObserver;
	};

	rt.registerSymbol = (sym: string, value: unknown): void => {
		if (rt._y !== undefined) {
			rt._y[sym] = value;
		}
	};

	rt.onDecodeSlot = (decoder): void => {
		rt._e = decoder;
	};

	rt.onStructuralBlock = (handler): void => {
		rt._b = handler;
	};

	if (rt._b === undefined) {
		rt._b = (anchorNodeId, blockSym, value, frame, sigId) => {
			void import('./structural').then(
				({ installStructuralReconciler }) => {
					installStructuralReconciler(rt);
					rt._b?.(anchorNodeId, blockSym, value, frame, sigId);
				},
				(err: unknown) => {
					console.error('Kelva structural reconciler failed to load:', err);
				},
			);
		};
	}

	rt.onSoftNav = (listener: SoftNavListener): (() => void) => {
		navListeners.add(listener);
		return () => {
			navListeners.delete(listener);
		};
	};

	rt.resetFramesFrom = (minFrameId: number): void => {
		const retired: KbpFrameView[] = [];
		for (const [fid, frame] of Array.from(rt.frames.entries())) {
			if (fid >= minFrameId) {
				retired.push(frame);
				rt.frames.delete(fid);
			}
		}
		for (const fid of Array.from(rt._rf.keys())) {
			if (fid >= minFrameId) {
				rt._rf.delete(fid);
			}
		}
		for (const sigId of Array.from(rt.cowSignals.keys())) {
			if (sigId >>> 16 >= minFrameId) {
				rt.cowSignals.delete(sigId);
			}
		}
		rt._evict?.(minFrameId);
		rt.softNavCount += 1;
		for (const listener of navListeners) {
			listener(retired);
		}
	};

	rt.resetForSoftNav = (shellFrame?: ArrayBuffer | Uint8Array): KbpFrameView | null => {
		rt.resetFramesFrom?.(0);
		return shellFrame !== undefined ? rt.pushFrame(shellFrame) : null;
	};

	rt.disposeMountsIn = (root: ParentNode, includeRoot = true): void => {
		const nodes = Array.from(root.querySelectorAll('[data-kv-mount],[data-kv-island]')).reverse();
		if (includeRoot && root instanceof Element && (root.hasAttribute('data-kv-mount') || root.hasAttribute('data-kv-island'))) {
			nodes.push(root);
		}
		for (const el of nodes) {
			visibleObserver?.unobserve(el);
			visibleCallbacks.delete(el);
			triggerCancels.get(el)?.();
			triggerCancels.delete(el);
			const raw = el.getAttribute('data-kv-mount');
			const id = raw !== null ? Number.parseInt(raw, 10) : Number.NaN;
			if (!Number.isNaN(id)) {
				if (rt._d !== undefined) {
					delete rt._d[id];
				}
				if (rt._tr !== undefined) {
					delete rt._tr[id];
				}
				rt.scopes.delete(id);
			}
			const cleanup = (el as unknown as { _c?: (() => void) | (() => void)[] })._c;
			if (cleanup !== undefined) {
				delete (el as unknown as { _c?: (() => void) | (() => void)[] })._c;
				const fns = Array.isArray(cleanup) ? cleanup : typeof cleanup === 'function' ? [cleanup] : [];
				for (const fn of fns) {
					if (typeof fn !== 'function') {
						continue;
					}
					try {
						fn();
					} catch (err) {
						console.error('Kelva mount cleanup failed:', err);
					}
				}
			}
		}
	};

	rt.swapAsyncSlot = (slotId: number, content: HTMLTemplateElement | DocumentFragment | string): Element | null => {
		if (typeof document === 'undefined') {
			return null;
		}
		const escapedId = String(slotId).replace(/["\\]/g, '\\$&');
		const slot = document.querySelector(`[data-kv-slot="${escapedId}"]`);
		if (slot === null) {
			return null;
		}
		rt.disposeMountsIn(slot, false);
		if (typeof content === 'string') {
			slot.innerHTML = rt._tt ? rt._tt(content) : toTrustedHtml(content);
		} else if ('content' in content) {
			rt.registerEvents(content.getAttribute('data-kv-ev'));
			slot.replaceChildren(content.content);
			content.remove();
		} else {
			slot.replaceChildren(content);
		}
		rt.activateMounts(slot);
		return slot;
	};

	rt._mt = (el: Element, trigger: string, run: () => void): void => {
		scheduleTrigger(el, trigger, run, visibleCallbacks, triggerCancels, getVisibleObserver, false);
	};

	if (rt._pt !== undefined && rt._pt.length > 0) {
		for (const [el, trig, go] of rt._pt.splice(0)) {
			if (el.isConnected) {
				rt._mt(el, trig, go);
			}
		}
	}

	const hydrateIsland = (el: Element): void => {
		const raw = el.getAttribute('data-kv-island');
		if (raw === null || raw.length === 0) {
			return;
		}
		const p1 = raw.indexOf(':');
		const p2 = p1 >= 0 ? raw.indexOf(':', p1 + 1) : -1;
		const sym = p1 < 0 ? raw : raw.slice(0, p1);
		const scopeId = p1 < 0 ? -1 : Number.parseInt(p2 < 0 ? raw.slice(p1 + 1) : raw.slice(p1 + 1, p2), 10);
		const trigger = p2 < 0 ? 'load' : raw.slice(p2 + 1);

		const activate = (): void => {
			if (!el.isConnected) {
				return;
			}
			const needsScope = !Number.isNaN(scopeId) && scopeId >= 0;
			const initScope = needsScope
				? Promise.all([import('./chunk-helpers'), import('./kbp')]).then(([{ ensureKbpRuntime }, { installKbpDecoder }]) => {
						ensureKbpRuntime(rt);
						installKbpDecoder(rt);
					})
				: Promise.resolve();
			void Promise.all([rt.resolveSymbol(sym), import('../render'), initScope])
				.then(([resolved, { mount }]) => {
					if (!el.isConnected || typeof resolved !== 'function') {
						return;
					}
					const props: Record<string, unknown> = {};
					if (needsScope && typeof rt.readScope === 'function') {
						const scopeView = rt.readScope(scopeId);
						if (scopeView !== null && scopeView.kind === 'lexical') {
							const rawProps = scopeView.readSlot(0);
							if (typeof rawProps === 'object' && rawProps !== null) {
								Object.assign(props, rawProps);
							}
						}
					}
					el.replaceChildren();
					const unmount = mount(resolved as Component<Record<string, unknown>>, props, el);
					const host = el as unknown as { _c?: (() => void)[] };
					host._c ??= [];
					host._c.push(unmount);
				})
				.catch((err: unknown) => {
					console.error(`Kelva island "${sym}" failed:`, err);
				});
		};

		scheduleTrigger(el, trigger, activate, visibleCallbacks, triggerCancels, getVisibleObserver, true);
	};

	rt._is = hydrateIsland;
	if (rt._pi !== undefined && rt._pi.length > 0) {
		for (const el of rt._pi.splice(0)) {
			if (el.isConnected) {
				hydrateIsland(el);
			}
		}
	}
}

export function installNavExt(runtime?: KelvaRuntime): MemoryCompactor | null {
	const candidate = runtime ?? getKelvaRuntime();
	if (candidate === undefined || typeof candidate.pushFrame !== 'function') {
		(globalThis as KelvaExtGlobal).__KELVA_EXT__ = installNavExt;
		return null;
	}
	if (installedLifecycleRuntimes.has(candidate)) {
		return null;
	}
	installedLifecycleRuntimes.add(candidate);
	installLifecycleHooks(candidate);
	return createMemoryCompactor({ runtime: candidate });
}
