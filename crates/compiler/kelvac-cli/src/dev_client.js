if (!window.__KELVA_DEV_CLIENT__) {
	window.__KELVA_DEV_CLIENT__ = true;

	const OVERLAY_ID = '__kelva_dev_overlay__';
	let lastBuildHash = null;
	let lastServerId = null;
	let reloading = false;
	let refreshing = false;
	let hasPendingRefresh = false;
	let pendingRefreshPayload = null;

	function triggerFullReload() {
		if (reloading) return;
		reloading = true;
		hasPendingRefresh = false;
		pendingRefreshPayload = null;
		clearOverlay();
		window.location.reload();
	}

	function clearOverlay() {
		const existing = document.getElementById(OVERLAY_ID);
		if (existing) existing.remove();
	}

	function showDiagnostics(diagnostics) {
		clearOverlay();
		if (!Array.isArray(diagnostics) || diagnostics.length === 0) return;

		const host = document.createElement('div');
		host.id = OVERLAY_ID;
		host.style.cssText = 'position:fixed;inset:0;z-index:2147483647;pointer-events:auto;';
		const shadow = host.attachShadow({ mode: 'open' });

		const style = document.createElement('style');
		style.textContent = [
			':host { all: initial; }',
			'.backdrop { position: fixed; inset: 0; background: rgba(9, 11, 16, 0.84); backdrop-filter: blur(4px); display: flex; align-items: flex-start; justify-content: center; padding: 32px 20px; overflow: auto; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; color: #f3f4f6; }',
			'.panel { width: min(880px, 100%); background: #141821; border: 1px solid #ef4444; border-radius: 12px; box-shadow: 0 24px 64px rgba(0, 0, 0, 0.55); overflow: hidden; }',
			'.header { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 14px 18px; background: #261419; border-bottom: 1px solid #4c1d24; }',
			'.title { font-size: 15px; font-weight: 700; color: #fca5a5; margin: 0; }',
			'.dismiss { appearance: none; border: 1px solid #4b5563; background: #1f2430; color: #e5e7eb; border-radius: 6px; padding: 5px 10px; font-size: 12px; cursor: pointer; }',
			'.dismiss:hover { background: #2d3445; }',
			'.list { padding: 16px 18px; display: flex; flex-direction: column; gap: 14px; }',
			'.card { background: #0e1118; border: 1px solid #262c3a; border-radius: 8px; padding: 14px; }',
			'.row { display: flex; align-items: baseline; gap: 8px; flex-wrap: wrap; }',
			'.badge { display: inline-block; padding: 2px 7px; border-radius: 4px; font-size: 12px; font-weight: 700; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; background: #7f1d1d; color: #fecaca; }',
			'.msg { font-size: 14px; font-weight: 600; color: #f9fafb; }',
			'.loc { margin-top: 6px; font-size: 12px; color: #93c5fd; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }',
			'.frame { margin: 10px 0 0; padding: 10px 12px; background: #090b10; border: 1px solid #1f2430; border-radius: 6px; overflow-x: auto; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 13px; line-height: 1.5; color: #e5e7eb; white-space: pre; }',
			'.caret { color: #f87171; font-weight: 700; }',
			'.help { margin-top: 8px; font-size: 13px; color: #86efac; }',
		].join('\n');
		shadow.appendChild(style);

		const backdrop = document.createElement('div');
		backdrop.className = 'backdrop';

		const panel = document.createElement('div');
		panel.className = 'panel';

		const header = document.createElement('div');
		header.className = 'header';

		const title = document.createElement('h2');
		title.className = 'title';
		title.textContent = `Kelva Compiler Error (${diagnostics.length})`;

		const dismiss = document.createElement('button');
		dismiss.className = 'dismiss';
		dismiss.type = 'button';
		dismiss.textContent = 'Dismiss (Esc)';
		dismiss.addEventListener('click', clearOverlay);

		header.appendChild(title);
		header.appendChild(dismiss);
		panel.appendChild(header);

		const list = document.createElement('div');
		list.className = 'list';

		for (const d of diagnostics) {
			const card = document.createElement('div');
			card.className = 'card';

			const row = document.createElement('div');
			row.className = 'row';

			const badge = document.createElement('span');
			badge.className = 'badge';
			badge.textContent = d.code || 'ERR';

			const msg = document.createElement('span');
			msg.className = 'msg';
			msg.textContent = d.message || 'Compilation error';

			row.appendChild(badge);
			row.appendChild(msg);
			card.appendChild(row);

			if (d.file) {
				const loc = document.createElement('div');
				loc.className = 'loc';
				loc.textContent = `${d.file}:${d.line || 1}:${d.column || 1}`;
				card.appendChild(loc);
			}

			if (typeof d.source_line === 'string') {
				const lineNum = String(d.line || 1);
				const lineChars = Array.from(d.source_line);
				const col = Math.max(1, Number(d.column || 1));
				const maxLen = Math.max(1, lineChars.length - col + 1);
				const spanLen = typeof d.span_start === 'number' && typeof d.span_end === 'number' && d.span_end > d.span_start ? Math.min(d.span_end - d.span_start, maxLen) : 1;
				const gutterPad = ' '.repeat(lineNum.length);
				const caretPad = ' '.repeat(col - 1);
				const carets = '^'.repeat(Math.max(1, spanLen));

				const pre = document.createElement('pre');
				pre.className = 'frame';
				const codeLine = document.createTextNode(`${lineNum} | ${d.source_line}\n${gutterPad} | ${caretPad}`);
				const caretSpan = document.createElement('span');
				caretSpan.className = 'caret';
				caretSpan.textContent = carets;
				pre.appendChild(codeLine);
				pre.appendChild(caretSpan);
				card.appendChild(pre);
			}

			if (d.help) {
				const help = document.createElement('div');
				help.className = 'help';
				help.textContent = `help: ${d.help}`;
				card.appendChild(help);
			}

			list.appendChild(card);
		}

		panel.appendChild(list);
		backdrop.appendChild(panel);
		shadow.appendChild(backdrop);

		const mount = document.body || document.documentElement;
		if (mount) mount.appendChild(host);
	}

	window.addEventListener('keydown', (ev) => {
		if (ev.key === 'Escape') clearOverlay();
	});

	function stylesheetStem(pathname) {
		const file = pathname.split('/').pop() || '';
		const noExt = file.replace(/\.css$/i, '');
		return noExt.replace(/[.-][0-9a-zA-Z_-]{6,}$/, '');
	}

	function swapStylesheetLink(link, nextHref) {
		if (!link.parentNode) return;
		const clone = link.cloneNode(false);
		clone.setAttribute('data-kelva-css-pending', '1');
		clone.setAttribute('href', nextHref);
		const cleanup = () => {
			clone.onload = null;
			clone.onerror = null;
		};
		clone.onload = () => {
			cleanup();
			clone.removeAttribute('data-kelva-css-pending');
			link.remove();
		};
		clone.onerror = () => {
			cleanup();
			clone.remove();
		};
		link.insertAdjacentElement('afterend', clone);
	}

	function updateStylesheets(payload) {
		const ts = String(payload?.timestamp || Date.now());
		const targetHref = typeof payload?.href === 'string' && payload.href.length > 0 ? payload.href : null;
		const manifestSheets = Array.isArray(payload?.stylesheets) ? payload.stylesheets : [];
		const links = Array.from(document.querySelectorAll('link[rel="stylesheet"]')).filter((link) => !link.hasAttribute('data-kelva-css-pending'));
		for (const link of links) {
			const rawHref = link.getAttribute('href');
			if (!rawHref) continue;
			try {
				const url = new URL(rawHref, window.location.href);
				if (targetHref !== null && !url.pathname.endsWith(targetHref)) {
					continue;
				}
				if (manifestSheets.length > 0) {
					const stem = stylesheetStem(url.pathname);
					const match =
						manifestSheets.find((s) => s === url.pathname) ||
						manifestSheets.find((s) => stylesheetStem(s) === stem) ||
						(links.length === 1 && manifestSheets.length === 1 ? manifestSheets[0] : null);
					if (match) {
						const nextUrl = new URL(match, window.location.href);
						nextUrl.searchParams.set('t', ts);
						swapStylesheetLink(link, nextUrl.pathname + nextUrl.search + nextUrl.hash);
						continue;
					}
				}
				url.searchParams.set('t', ts);
				swapStylesheetLink(link, url.pathname + url.search + url.hash);
			} catch {
				// Ignore malformed stylesheet URLs.
			}
		}
	}

	async function applyStreamSoftRefresh(response) {
		const view = document.querySelector('[data-kv-view]');
		if (!view || !response.body) return false;
		const currentLayout = view.getAttribute('data-kv-layout') || '';
		const incomingLayout = response.headers.get('x-kelva-layout') || '';
		if (currentLayout !== incomingLayout) {
			void response.body.cancel().catch(() => {});
			return false;
		}
		const expectedDepth = currentLayout ? currentLayout.split(',').filter(Boolean).length : 0;
		const rawSwapDepth = response.headers.get('x-kelva-swap-depth');
		if (rawSwapDepth !== null && Number.parseInt(rawSwapDepth, 10) < expectedDepth) {
			void response.body.cancel().catch(() => {});
			return false;
		}

		const bytes = new Uint8Array(await response.arrayBuffer());
		if (reloading) return false;
		const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
		const utf8 = new TextDecoder();
		const runtime = window.__KELVA__;

		let pos = 0;
		let htmlShell = null;
		let shellKbp = null;
		const asyncSwaps = [];
		const deltaFrames = [];
		let sawEnd = false;

		while (pos + 8 <= bytes.byteLength) {
			const kind = dv.getUint8(pos);
			const frameId = dv.getUint16(pos + 2, true);
			const payloadLen = dv.getUint32(pos + 4, true);
			const pad = (8 - (payloadLen & 7)) & 7;
			const total = 8 + payloadLen + pad;
			if (pos + total > bytes.byteLength) break;
			const payload = bytes.slice(pos + 8, pos + 8 + payloadLen);
			pos += total;

			if (kind === 0x01) {
				htmlShell = utf8.decode(payload);
			} else if (kind === 0x02) {
				if (payload.byteLength < 48) return false;
				const kbpDv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
				const incomingHash = kbpDv.getUint32(8, true);
				if (runtime?.buildHash && incomingHash !== runtime.buildHash) {
					return false;
				}
				const fId = kbpDv.getUint16(12, true);
				if (fId === 0 || frameId === 0) {
					shellKbp = payload;
				} else {
					deltaFrames.push(payload);
				}
			} else if (kind === 0x03) {
				asyncSwaps.push([frameId, utf8.decode(payload)]);
			} else if (kind === 0xff) {
				sawEnd = true;
			}
		}

		if (htmlShell === null || !sawEnd) return false;
		const canResetFrames = runtime && ((typeof runtime.resetFramesFrom === 'function' && typeof runtime.pushFrame === 'function') || typeof runtime.resetForSoftNav === 'function');
		if (shellKbp && !canResetFrames) {
			return false;
		}

		if (runtime && typeof runtime.disposeMountsIn === 'function') {
			runtime.disposeMountsIn(view);
		}
		const incomingEvents = response.headers.get('x-kelva-events');
		if (incomingEvents && runtime && typeof runtime.registerEvents === 'function') {
			runtime.registerEvents(incomingEvents);
		}
		view.innerHTML = htmlShell;
		const encodedTitle = response.headers.get('x-kelva-title');
		if (encodedTitle) {
			try {
				document.title = decodeURIComponent(encodedTitle);
			} catch {
				document.title = encodedTitle;
			}
		}
		if (shellKbp) {
			if (typeof runtime.resetFramesFrom === 'function' && typeof runtime.pushFrame === 'function') {
				runtime.resetFramesFrom(0);
				runtime.pushFrame(shellKbp);
			} else {
				runtime.resetForSoftNav(shellKbp);
			}
		}
		for (const df of deltaFrames) {
			if (runtime && typeof runtime.pushFrame === 'function') {
				runtime.pushFrame(df);
			}
		}
		for (const [slotId, html] of asyncSwaps) {
			if (runtime && typeof runtime.swapAsyncSlot === 'function') {
				runtime.swapAsyncSlot(slotId, html);
			}
		}
		if (runtime && typeof runtime.activateMounts === 'function') {
			runtime.activateMounts(view);
		}
		return true;
	}

	async function softRefresh(payload) {
		if (reloading) return;
		clearOverlay();
		if (refreshing) {
			hasPendingRefresh = true;
			pendingRefreshPayload = payload;
			return;
		}
		refreshing = true;
		const sx = window.scrollX;
		const sy = window.scrollY;
		try {
			if (typeof window.__KELVA_NAV_REFRESH__ === 'function') {
				await window.__KELVA_NAV_REFRESH__();
				if (reloading) return;
				window.scrollTo(sx, sy);
				return;
			}
			const url = new URL(window.location.href);
			if (payload?.timestamp) {
				url.searchParams.set('__kv_t', String(payload.timestamp));
			}
			const reqHeaders = { 'x-kelva-stream': '1' };
			const currentLayout = document.querySelector('[data-kv-view]')?.getAttribute('data-kv-layout') || '';
			if (currentLayout) {
				reqHeaders['x-kelva-layouts'] = currentLayout;
			}
			const res = await fetch(url.toString(), { method: 'GET', headers: reqHeaders, cache: 'no-store' });
			if (reloading) return;
			if (!res.ok) {
				triggerFullReload();
				return;
			}
			const ct = res.headers.get('content-type') || '';
			if (ct.includes('application/x-kelva-stream')) {
				const applied = await applyStreamSoftRefresh(res);
				if (reloading) return;
				if (applied) {
					window.scrollTo(sx, sy);
					return;
				}
			} else if (ct.includes('text/html')) {
				const view = document.querySelector('[data-kv-view]');
				if (view) {
					const html = await res.text();
					if (reloading) return;
					const doc = new DOMParser().parseFromString(html, 'text/html');
					const nextView = doc.querySelector('[data-kv-view]');
					if (nextView) {
						const runtime = window.__KELVA__;
						if (runtime && typeof runtime.disposeMountsIn === 'function') {
							runtime.disposeMountsIn(view);
						}
						view.innerHTML = nextView.innerHTML;
						if (runtime && typeof runtime.activateMounts === 'function') {
							runtime.activateMounts(view);
						}
						window.scrollTo(sx, sy);
						return;
					}
				}
			}
			triggerFullReload();
		} catch {
			triggerFullReload();
		} finally {
			refreshing = false;
			if (!reloading && hasPendingRefresh) {
				const nextPayload = pendingRefreshPayload;
				hasPendingRefresh = false;
				pendingRefreshPayload = null;
				void softRefresh(nextPayload);
			}
		}
	}

	const es = new EventSource('/_kv/dev/events');

	es.addEventListener('connected', (ev) => {
		try {
			const data = JSON.parse(ev.data || '{}');
			const isWaitingPage = Boolean(document.body?.hasAttribute('data-kelva-waiting'));
			if (isWaitingPage && data.backend_ready === true) {
				triggerFullReload();
				return;
			}
			if (typeof data.server_id === 'number') {
				if (lastServerId !== null && data.server_id !== lastServerId) {
					if (data.backend_ready !== false) {
						triggerFullReload();
						return;
					}
				} else {
					lastServerId = data.server_id;
				}
			}
			if (typeof data.build_hash === 'number') {
				if (lastBuildHash !== null && data.build_hash !== 0 && data.build_hash !== lastBuildHash) {
					triggerFullReload();
					return;
				}
				lastBuildHash = data.build_hash;
			}
		} catch {
			// Ignore parse errors.
		}
	});

	es.addEventListener('css-update', (ev) => {
		try {
			updateStylesheets(JSON.parse(ev.data || '{}'));
		} catch {
			updateStylesheets(null);
		}
	});

	es.addEventListener('soft-refresh', (ev) => {
		try {
			void softRefresh(JSON.parse(ev.data || '{}'));
		} catch {
			void softRefresh(null);
		}
	});

	es.addEventListener('full-reload', () => {
		triggerFullReload();
	});

	es.addEventListener('diagnostic', (ev) => {
		try {
			const data = JSON.parse(ev.data || '{}');
			const list = Array.isArray(data) ? data : data.diagnostics;
			showDiagnostics(list || []);
		} catch {
			// Ignore parse errors.
		}
	});

	es.addEventListener('clear-diagnostics', () => {
		clearOverlay();
	});
}
