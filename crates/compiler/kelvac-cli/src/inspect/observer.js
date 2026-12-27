(() => {
	if (window.__kelvacInspect) return;

	const state = {
		fpMs: null,
		fcpMs: null,
		lcpCandidates: [],
		layoutShifts: [],
		longTasks: [],
		loafEntries: [],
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
		state.longTasks.push({
			ts_ms: entry.startTime,
			end_ms: entry.startTime + entry.duration,
			duration_ms: entry.duration,
			blocking_ms: Math.max(0, entry.duration - 50),
			script_url: scriptUrl,
		});
	});

	observeType('long-animation-frame', (entry) => {
		const scripts = Array.isArray(entry.scripts)
			? entry.scripts.map((s) => ({
					start_ms: s.startTime || 0,
					end_ms: (s.startTime || 0) + (s.duration || 0),
					duration_ms: s.duration || 0,
					invoker: s.invoker || null,
					source_url: s.sourceURL || null,
					function_name: s.sourceFunctionName || null,
					char_pos: typeof s.sourceCharPosition === 'number' && s.sourceCharPosition >= 0 ? s.sourceCharPosition : null,
				}))
			: [];
		state.loafEntries.push({
			ts_ms: entry.startTime,
			end_ms: entry.startTime + entry.duration,
			duration_ms: entry.duration,
			blocking_ms: typeof entry.blockingDuration === 'number' ? Math.max(0, entry.blockingDuration) : Math.max(0, entry.duration - 50),
			scripts,
		});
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

	function pickBestLoafScript(scripts, startMs, endMs) {
		let best = null;
		for (const s of scripts) {
			if (s.start_ms <= endMs + 5 && s.end_ms >= startMs - 5) {
				if (!best || s.duration_ms > best.duration_ms) {
					best = s;
				}
			}
		}
		if (!best) {
			for (const s of scripts) {
				if (!best || s.duration_ms > best.duration_ms) {
					best = s;
				}
			}
		}
		return best;
	}

	function buildAttributedLongTasks() {
		const merged = [];
		const matchedLoafs = new Set();

		for (const lt of state.longTasks) {
			let bestScript = null;
			for (const loaf of state.loafEntries) {
				if (loaf.ts_ms <= lt.end_ms + 5 && loaf.end_ms >= lt.ts_ms - 5) {
					matchedLoafs.add(loaf);
					const cand = pickBestLoafScript(loaf.scripts, lt.ts_ms, lt.end_ms);
					if (cand && (!bestScript || cand.duration_ms > bestScript.duration_ms)) {
						bestScript = cand;
					}
				}
			}
			merged.push({
				ts_ms: lt.ts_ms,
				duration_ms: lt.duration_ms,
				blocking_ms: lt.blocking_ms,
				script_url: bestScript?.source_url || lt.script_url || null,
				function_name: bestScript?.function_name || bestScript?.invoker || null,
				invoker: bestScript?.invoker || null,
				char_pos: bestScript?.source_url ? (bestScript.char_pos ?? null) : null,
			});
		}

		for (const loaf of state.loafEntries) {
			if (matchedLoafs.has(loaf)) continue;
			if (loaf.duration_ms <= 50 || !(loaf.blocking_ms > 0) || loaf.scripts.length === 0) continue;
			const bestScript = pickBestLoafScript(loaf.scripts, loaf.ts_ms, loaf.end_ms);
			merged.push({
				ts_ms: loaf.ts_ms,
				duration_ms: loaf.duration_ms,
				blocking_ms: loaf.blocking_ms,
				script_url: bestScript?.source_url || null,
				function_name: bestScript?.function_name || bestScript?.invoker || null,
				invoker: bestScript?.invoker || null,
				char_pos: bestScript?.source_url ? (bestScript.char_pos ?? null) : null,
			});
		}

		merged.sort((a, b) => a.ts_ms - b.ts_ms);
		return merged;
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
				long_tasks: buildAttributedLongTasks(),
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
