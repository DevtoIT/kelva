(() => {
	if (window.__kelvacInspect) return;

	const state = {
		fpMs: null,
		fcpMs: null,
		lcpCandidates: [],
		layoutShifts: [],
		longTasks: [],
		eventTimings: [],
		slotSwaps: [],
		mountAttrs: [],
		cspViolations: [],
		navTransitions: [],
		lastUrl: location.pathname + location.search,
	};

	function cssSelector(el) {
		if (el?.nodeType !== 1) return null;
		const tag = el.tagName.toLowerCase();
		if (el.id) return `${tag}#${el.id}`;
		const slot = el.getAttribute?.('data-kv-slot') ?? null;
		if (slot !== null) return `${tag}[data-kv-slot="${slot}"]`;
		if (el.classList && el.classList.length > 0) {
			return `${tag}.${Array.from(el.classList).slice(0, 2).join('.')}`;
		}
		return tag;
	}

	function observeType(type, cb, extra) {
		try {
			const po = new PerformanceObserver((list) => {
				for (const entry of list.getEntries()) {
					cb(entry);
				}
			});
			po.observe(Object.assign({ type, buffered: true }, extra || {}));
		} catch {
			// Unsupported entry type in this browser build.
		}
	}

	observeType('paint', (entry) => {
		if (entry.name === 'first-paint' && state.fpMs === null) {
			state.fpMs = entry.startTime;
		} else if (entry.name === 'first-contentful-paint' && state.fcpMs === null) {
			state.fcpMs = entry.startTime;
		}
	});

	observeType('largest-contentful-paint', (entry) => {
		state.lcpCandidates.push({ ts_ms: entry.startTime, selector: cssSelector(entry.element), size: entry.size || 0 });
	});

	observeType('layout-shift', (entry) => {
		const selectors = [];
		let shiftPx = null;
		if (Array.isArray(entry.sources)) {
			for (const src of entry.sources) {
				const sel = cssSelector(src.node);
				if (sel) selectors.push(sel);
				if (src.previousRect && src.currentRect) {
					const dy = src.currentRect.top - src.previousRect.top;
					if (shiftPx === null || Math.abs(dy) > Math.abs(shiftPx)) {
						shiftPx = dy;
					}
				}
			}
		}
		let afterSlot = null;
		const lastSlot = state.slotSwaps[state.slotSwaps.length - 1];
		if (lastSlot && entry.startTime - lastSlot.ts_ms <= 150) {
			afterSlot = lastSlot.slot;
		}
		state.layoutShifts.push({
			ts_ms: entry.startTime,
			value: entry.value || 0,
			had_recent_input: Boolean(entry.hadRecentInput),
			selectors,
			shift_px: shiftPx,
			after_slot: afterSlot,
		});
	});

	observeType('longtask', (entry) => {
		const attr = Array.isArray(entry.attribution) ? entry.attribution[0] : null;
		const scriptUrl = attr?.containerSrc || null;
		state.longTasks.push({ ts_ms: entry.startTime, duration_ms: entry.duration, blocking_ms: Math.max(0, entry.duration - 50), script_url: scriptUrl });
	});

	observeType(
		'event',
		(entry) => {
			if (entry.interactionId && entry.interactionId > 0) {
				state.eventTimings.push({ ts_ms: entry.startTime, duration_ms: entry.duration, name: entry.name });
			}
		},
		{ durationThreshold: 16 },
	);

	document.addEventListener('securitypolicyviolation', (ev) => {
		state.cspViolations.push({
			ts_ms: performance.now(),
			violated_directive: ev.violatedDirective || ev.effectiveDirective || 'unknown',
			blocked_uri: ev.blockedURI || null,
			source_file: ev.sourceFile || null,
			line: ev.lineNumber || null,
		});
	});

	const seenMounts = new Set();
	function recordMountsFrom(root) {
		if (root?.nodeType !== 1) return;
		if (root.hasAttribute?.('data-kv-mount')) {
			const val = root.getAttribute('data-kv-mount');
			if (val && !seenMounts.has(val)) {
				seenMounts.add(val);
				state.mountAttrs.push(val);
			}
		}
		if (root.querySelectorAll) {
			for (const el of root.querySelectorAll('[data-kv-mount]')) {
				const val = el.getAttribute('data-kv-mount');
				if (val && !seenMounts.has(val)) {
					seenMounts.add(val);
					state.mountAttrs.push(val);
				}
			}
		}
	}

	function checkUrlChange() {
		const cur = location.pathname + location.search;
		if (cur !== state.lastUrl) {
			state.navTransitions.push({ ts_ms: performance.now(), from: state.lastUrl, to: cur });
			state.lastUrl = cur;
		}
	}

	window.addEventListener('popstate', checkUrlChange);

	const mo = new MutationObserver((mutations) => {
		const now = performance.now();
		checkUrlChange();
		for (const m of mutations) {
			if (m.type === 'childList') {
				for (const node of m.addedNodes) {
					if (node.nodeType !== 1) continue;
					recordMountsFrom(node);
					const slotAttr = node.getAttribute?.('data-kv-slot') ?? m.target?.getAttribute?.('data-kv-slot') ?? null;
					if (slotAttr !== null) {
						state.slotSwaps.push({ ts_ms: now, slot: String(slotAttr) });
					}
				}
			}
		}
	});

	const startObserving = () => {
		if (document.documentElement) {
			recordMountsFrom(document.documentElement);
			mo.observe(document.documentElement, { childList: true, subtree: true });
		}
	};

	if (document.documentElement) {
		startObserving();
	} else {
		document.addEventListener('DOMContentLoaded', startObserving, { once: true });
	}

	window.__kelvacInspect = {
		collect() {
			checkUrlChange();
			if (document.documentElement) recordMountsFrom(document.documentElement);
			const nav = performance.getEntriesByType('navigation')[0] || null;
			const inlineLoader = Boolean(document.querySelector('script[data-kv-base], script[data-kv-hash]'));
			return {
				fp_ms: state.fpMs,
				fcp_ms: state.fcpMs,
				lcp_candidates: state.lcpCandidates,
				layout_shifts: state.layoutShifts,
				long_tasks: state.longTasks,
				event_timings: state.eventTimings,
				slot_swaps: state.slotSwaps,
				mount_attrs: state.mountAttrs,
				csp_violations: state.cspViolations,
				nav_transitions: state.navTransitions,
				ttfb_ms: nav ? nav.responseStart : null,
				dom_content_loaded_ms: nav && nav.domContentLoadedEventEnd > 0 ? nav.domContentLoadedEventEnd : null,
				load_ms: nav && nav.loadEventEnd > 0 ? nav.loadEventEnd : null,
				inline_loader: inlineLoader,
				current_path: location.pathname + location.search,
			};
		},
		nextPaint() {
			return new Promise((resolve) => {
				requestAnimationFrame(() => {
					requestAnimationFrame(() => resolve(performance.now()));
				});
			});
		},
	};
})();
