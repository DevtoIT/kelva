const DEFAULT_MAX_SCROLL_ENTRIES = 50;

let historyScrollKeySeq = 1;

interface ScrollPos {
	x: number;
	y: number;
}

export function readHistoryScrollKey(state: unknown): number | null {
	if (state !== null && typeof state === 'object' && '__kvScrollKey' in state) {
		const raw = (state as { readonly __kvScrollKey?: unknown }).__kvScrollKey;
		if (typeof raw === 'number' && Number.isFinite(raw)) {
			return raw;
		}
	}
	return null;
}

export function withHistoryScrollKey(state: unknown, key: number): unknown {
	if (state === null || state === undefined) {
		return { __kvScrollKey: key };
	}
	if (typeof state === 'object' && !Array.isArray(state)) {
		return { ...(state as Record<string, unknown>), __kvScrollKey: key };
	}
	return state;
}

export function scrollToHashOrTop(hash: string): void {
	if (typeof window === 'undefined' || typeof document === 'undefined') {
		return;
	}
	if (hash.length > 1) {
		let targetId = hash.slice(1);
		try {
			targetId = decodeURIComponent(targetId);
		} catch {}
		const hashTarget = document.getElementById(targetId);
		if (hashTarget !== null) {
			hashTarget.scrollIntoView();
			return;
		}
	}
	window.scrollTo(0, 0);
}

export interface ScrollHistory {
	init(href: string): void;
	saveCurrent(): void;
	push(state: unknown, href: string): void;
	replace(state: unknown, href: string): void;
	restore(key: number | null): void;
	onScroll(): void;
	dispose(): void;
}

export function createScrollHistory(maxEntries = DEFAULT_MAX_SCROLL_ENTRIES): ScrollHistory {
	const positions = new Map<number, ScrollPos>();
	let currentKey: number | null = null;
	let rafId = 0;
	let previousScrollRestoration: ScrollRestoration | null = null;

	function allocKey(): number {
		const key = historyScrollKeySeq;
		historyScrollKeySeq += 1;
		return key;
	}

	function savePosition(key: number, x: number, y: number): void {
		const existing = positions.get(key);
		if (existing !== undefined) {
			existing.x = x;
			existing.y = y;
			return;
		}
		if (positions.size >= maxEntries) {
			const oldest = positions.keys().next().value;
			if (oldest !== undefined) {
				positions.delete(oldest);
			}
		}
		positions.set(key, { x, y });
	}

	return {
		init(href: string): void {
			if (typeof window === 'undefined' || window.history === undefined) {
				return;
			}
			if (previousScrollRestoration === null && 'scrollRestoration' in window.history) {
				try {
					previousScrollRestoration = window.history.scrollRestoration;
					window.history.scrollRestoration = 'manual';
				} catch {}
			}
			const existingKey = readHistoryScrollKey(window.history.state);
			if (existingKey !== null) {
				currentKey = existingKey;
				if (existingKey >= historyScrollKeySeq) {
					historyScrollKeySeq = existingKey + 1;
				}
				return;
			}
			currentKey = allocKey();
			try {
				window.history.replaceState(withHistoryScrollKey(window.history.state, currentKey), '', href);
			} catch {}
		},

		saveCurrent(): void {
			if (typeof window !== 'undefined' && currentKey !== null) {
				savePosition(currentKey, window.scrollX, window.scrollY);
			}
		},

		push(state: unknown, href: string): void {
			if (typeof window === 'undefined' || window.history === undefined) {
				return;
			}
			if (currentKey !== null) {
				savePosition(currentKey, window.scrollX, window.scrollY);
			}
			const nextKey = allocKey();
			currentKey = nextKey;
			window.history.pushState(withHistoryScrollKey(state, nextKey), '', href);
		},

		replace(state: unknown, href: string): void {
			if (typeof window === 'undefined' || window.history === undefined) {
				return;
			}
			if (currentKey === null) {
				currentKey = allocKey();
			}
			window.history.replaceState(withHistoryScrollKey(state, currentKey), '', href);
		},

		restore(key: number | null): void {
			if (key === null) {
				return;
			}
			currentKey = key;
			const saved = positions.get(key);
			if (saved !== undefined && typeof window !== 'undefined') {
				window.scrollTo(saved.x, saved.y);
			}
		},

		onScroll(): void {
			if (typeof window === 'undefined' || rafId !== 0) {
				return;
			}
			rafId = window.requestAnimationFrame(() => {
				rafId = 0;
				if (currentKey !== null) {
					savePosition(currentKey, window.scrollX, window.scrollY);
				}
			});
		},

		dispose(): void {
			if (rafId !== 0 && typeof window !== 'undefined') {
				window.cancelAnimationFrame(rafId);
				rafId = 0;
			}
			if (previousScrollRestoration !== null && typeof window !== 'undefined' && window.history !== undefined && 'scrollRestoration' in window.history) {
				try {
					window.history.scrollRestoration = previousScrollRestoration;
				} catch {}
				previousScrollRestoration = null;
			}
			positions.clear();
		},
	};
}
