import type { Browser } from 'playwright-core';

import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';

import type { RunningTestbed } from '../shared/testbed.ts';

import { attachPageErrorCollector, launchBrowser } from '../shared/env.ts';
import { buildTestbed, startTestbedServer } from '../shared/testbed.ts';

describe('Layer 2 SSR user-visible behavior (e2e/testbed)', () => {
	let testbed: RunningTestbed | undefined;
	let browser: Browser | undefined;

	before(async () => {
		await buildTestbed();
		testbed = await startTestbedServer();
		try {
			browser = await launchBrowser();
		} catch (err) {
			await testbed.stop();
			testbed = undefined;
			throw err;
		}
	});

	after(async () => {
		try {
			await browser?.close();
		} finally {
			await testbed?.stop();
		}
	});

	function getEnv(): { testbed: RunningTestbed; browser: Browser } {
		assert.ok(testbed, 'testbed server not initialized');
		assert.ok(browser, 'browser not initialized');
		return { testbed, browser };
	}

	it('/pure-static renders MDX with strict CSP, declarative cache headers, and zero client errors', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);
		const cspViolations: string[] = [];
		await page.addInitScript(() => {
			document.addEventListener('securitypolicyviolation', (e) => {
				(window as unknown as { __cspViolations?: string[] }).__cspViolations ??= [];
				(window as unknown as { __cspViolations: string[] }).__cspViolations.push(`${e.violatedDirective}:${e.blockedURI}`);
			});
		});

		try {
			const response = await page.goto(`${testbed.url}/pure-static`, { waitUntil: 'networkidle' });
			assert.ok(response);
			assert.equal(response.status(), 200);
			const headers = response.headers();
			const csp = headers['content-security-policy'] ?? '';
			assert.match(csp, /default-src 'self'/);
			assert.match(headers['cache-control'] ?? '', /max-age=60/, `expected declarative Cache-Control max-age=60, got: ${headers['cache-control']}`);

			const streamRes = await fetch(`${testbed.url}/pure-static`, { headers: { 'x-kelva-stream': '1' } });
			assert.equal(streamRes.status, 200);
			assert.match(streamRes.headers.get('cache-control') ?? '', /max-age=60/);
			assert.equal(streamRes.headers.get('x-kelva-cache-ttl'), '30', `expected declarative x-kelva-cache-ttl: 30 on stream response`);

			const text = await page.locator('main').textContent();
			assert.ok(text && text.trim().length > 20, 'expected rendered MDX content on /pure-static');

			const pageCsp = await page.evaluate(() => (window as unknown as { __cspViolations?: string[] }).__cspViolations ?? []);
			cspViolations.push(...pageCsp);
			assert.deepEqual(cspViolations, [], `unexpected CSP violations: ${cspViolations.join('; ')}`);
			assert.deepEqual(errors, [], `unexpected page errors: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('/landing handles above-the-fold lazy$ counter and below-the-fold visible island', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);

		try {
			await page.goto(`${testbed.url}/landing`, { waitUntil: 'networkidle' });
			await page.locator('#landing-page').waitFor();
			await page.locator('#hero-title').waitFor();

			// Above-the-fold lazy$ counter
			const initialCount = Number.parseInt((await page.locator('#count').textContent())?.trim() ?? '0', 10);
			await page.click('#counter-inc');
			await page.waitForFunction((expected: number) => Number.parseInt(document.querySelector('#count')?.textContent?.trim() ?? '', 10) === expected, initialCount + 1, {
				timeout: 10_000,
			});
			await page.click('#counter-dec');
			await page.waitForFunction((expected: number) => Number.parseInt(document.querySelector('#count')?.textContent?.trim() ?? '', 10) === expected, initialCount, {
				timeout: 10_000,
			});

			// Below-the-fold visible island should still be waiting before scroll
			assert.equal((await page.locator('#below-fold-status').textContent())?.trim(), 'waiting');

			// Scroll into view -> mounts island
			await page.locator('#below-fold-island').scrollIntoViewIfNeeded();
			await page.waitForFunction(() => document.querySelector('#below-fold-status')?.textContent?.trim() === 'mounted', undefined, { timeout: 10_000 });

			await page.click('#below-fold-ping');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#below-fold-pings')?.textContent?.trim() ?? '0', 10) >= 1, undefined, { timeout: 10_000 });
			assert.deepEqual(errors, [], `unexpected errors on /landing: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('/stream renders interactive shell while slot-b is gated, then swaps and hydrates slot-b on release', async () => {
		const { testbed, browser } = getEnv();
		await testbed.resetGates();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);

		try {
			const navPromise = page.goto(`${testbed.url}/stream?gate=slot-b,nested-slot`, { waitUntil: 'commit' });
			await navPromise;

			// Shell and fallback must be visible while slot-b is still gated
			await page.locator('#stream-shell').waitFor({ timeout: 10_000 });
			await page.locator('#slot-b-fallback').waitFor({ timeout: 10_000 });
			assert.equal(await page.locator('#slot-b-content').count(), 0);

			// Release slot-b and nested-slot via /__ctl
			await testbed.releaseGate('slot-b');
			await testbed.releaseGate('nested-slot');
			await page.locator('#slot-b-content').waitFor({ timeout: 10_000 });
			assert.equal((await page.locator('#slot-b-value').textContent())?.trim(), 'slot-b-ready');

			await page.locator('#nested-slot-content').waitFor({ timeout: 10_000 });
			assert.equal((await page.locator('#nested-slot-value').textContent())?.trim(), 'nested-slot-ready');

			// Interactive buttons inside shell and streamed slots work
			await page.click('#shell-inc');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#shell-count')?.textContent?.trim() ?? '0', 10) >= 1, undefined, { timeout: 10_000 });

			await page.click('#slot-b-btn');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#slot-b-clicks')?.textContent?.trim() ?? '0', 10) >= 1, undefined, { timeout: 10_000 });

			await page.click('#nested-slot-btn');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#nested-slot-clicks')?.textContent?.trim() ?? '0', 10) >= 1, undefined, { timeout: 10_000 });

			assert.deepEqual(errors, [], `unexpected errors on /stream: ${errors.join('; ')}`);
		} finally {
			await testbed.resetGates();
			await context.close();
		}
	});

	it('/stream keeps shell interactive and resolves slot-a when slot-b fails', async () => {
		const { testbed, browser } = getEnv();
		await testbed.resetGates();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);

		try {
			await page.goto(`${testbed.url}/stream?gate=slot-b`, { waitUntil: 'commit' });
			await page.locator('#stream-shell').waitFor({ timeout: 10_000 });
			await page.locator('#slot-b-fallback').waitFor({ timeout: 10_000 });

			await testbed.failGate('slot-b');
			await page.locator('#slot-a-content').waitFor({ timeout: 10_000 });
			await page.locator('[data-kv-error="1"]').waitFor({ timeout: 10_000 });

			assert.equal(await page.locator('#slot-b-content').count(), 0);
			await page.click('#shell-inc');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#shell-count')?.textContent?.trim() ?? '0', 10) === 1, undefined, { timeout: 10_000 });
			await page.click('#slot-a-btn');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#slot-a-clicks')?.textContent?.trim() ?? '0', 10) === 1, undefined, { timeout: 10_000 });
			assert.deepEqual(errors, [], `unexpected errors when slot-b fails: ${errors.join('; ')}`);
		} finally {
			await testbed.resetGates();
			await context.close();
		}
	});

	it('/reactive updates TextRunTable, attributes, conditionals, lists, and ScopeRegistry', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);

		try {
			await page.goto(`${testbed.url}/reactive`, { waitUntil: 'networkidle' });
			await page.locator('#reactive-page').waitFor();

			await page.click('#reactive-inc');
			await page.click('#reactive-title-toggle');
			await page.waitForFunction(
				() => (document.querySelector('#text-runs')?.textContent?.trim() ?? '') === 'Count: 2 | Doubled: 4 | Title: Resumable | StoreClicks: 1',
				undefined,
				{ timeout: 10_000 },
			);
			const borderColor = await page.locator('#attr-target').evaluate((el) => getComputedStyle(el).borderColor);
			assert.equal(borderColor, 'rgb(29, 78, 216)');

			await page.click('#toggle-attr');
			await page.waitForFunction(
				() => document.querySelector('#attr-target')?.getAttribute('data-active') === 'true' && document.querySelector('#attr-state')?.textContent?.trim() === 'on',
				undefined,
				{ timeout: 10_000 },
			);

			await page.click('#toggle-conditional');
			await page.waitForFunction(() => document.querySelectorAll('#conditional-on').length === 0 && document.querySelectorAll('#conditional-off').length === 1, undefined, {
				timeout: 10_000,
			});

			const listCountBefore = await page.locator('#reactive-list > *').count();
			await page.click('#list-add');
			await page.waitForFunction((expected: number) => document.querySelectorAll('#reactive-list > *').length === expected, listCountBefore + 1, { timeout: 10_000 });
			await page.click('#list-remove');
			await page.waitForFunction((expected: number) => document.querySelectorAll('#reactive-list > *').length === expected, listCountBefore, { timeout: 10_000 });

			await page.waitForFunction(() => document.querySelector('#scope-label')?.textContent?.trim() === 'client-heap-widget', undefined, { timeout: 10_000 });
			const pingsBefore = Number.parseInt((await page.locator('#scope-pings').textContent())?.trim() ?? '0', 10);
			await page.click('#scope-ping');
			await page.waitForFunction((expected: number) => Number.parseInt(document.querySelector('#scope-pings')?.textContent?.trim() ?? '0', 10) === expected, pingsBefore + 1, {
				timeout: 10_000,
			});

			assert.deepEqual(errors, [], `unexpected errors on /reactive: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('/workspace/a <-> /workspace/b preserves layout state over x-kelva-stream, handles history & rapid clicks, and falls back on /standalone', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);
		const streamHeaders: string[] = [];
		page.on('request', (req) => {
			if (req.headers()['x-kelva-stream'] === '1') {
				streamHeaders.push(new URL(req.url()).pathname);
			}
		});

		try {
			await page.goto(`${testbed.url}/workspace/a`, { waitUntil: 'networkidle' });
			await page.locator('#workspace-layout').waitFor();
			await page.locator('#workspace-a-page').waitFor();

			// Set persistent parent layout state
			await page.fill('#layout-note', 'keep-this-note');
			await page.click('#layout-inc');
			await page.waitForFunction(() => Number.parseInt(document.querySelector('#layout-count')?.textContent?.trim() ?? '0', 10) === 1, undefined, { timeout: 10_000 });

			// Soft nav A -> B
			await page.click('#ws-a-to-b');
			await page.locator('#workspace-b-page').waitFor({ timeout: 10_000 });
			assert.ok(streamHeaders.includes('/workspace/b'), `expected x-kelva-stream: 1 for /workspace/b, saw: ${streamHeaders.join(', ')}`);
			assert.equal(await page.locator('#layout-note').inputValue(), 'keep-this-note');
			assert.equal((await page.locator('#layout-count').textContent())?.trim(), '1');

			// Browser history back/forward (soft navigation preserves layout state)
			await page.goBack();
			await page.locator('#workspace-a-page').waitFor({ timeout: 10_000 });
			assert.equal(await page.locator('#layout-note').inputValue(), 'keep-this-note');

			await page.goForward();
			await page.locator('#workspace-b-page').waitFor({ timeout: 10_000 });
			assert.equal(await page.locator('#layout-note').inputValue(), 'keep-this-note');

			// Rapid B -> A -> B click cancellation in the same tick
			await page.evaluate(() => {
				(document.querySelector('#ws-link-a') as HTMLElement | null)?.click();
				(document.querySelector('#ws-link-b') as HTMLElement | null)?.click();
			});
			await page.waitForLoadState('networkidle');
			await page.waitForFunction(
				() =>
					window.location.pathname === '/workspace/b' && document.querySelectorAll('#workspace-b-page').length === 1 && document.querySelectorAll('#workspace-a-page').length === 0,
				undefined,
				{ timeout: 10_000 },
			);
			assert.ok(page.url().endsWith('/workspace/b'), `expected final URL /workspace/b, got ${page.url()}`);
			assert.equal(await page.locator('#workspace-b-page').count(), 1);
			assert.equal(await page.locator('#workspace-a-page').count(), 0);

			// Separate root layout fallback at /standalone
			await page.click('#ws-link-standalone');
			await page.locator('#standalone-layout').waitFor({ timeout: 10_000 });
			await page.locator('#standalone-page').waitFor({ timeout: 10_000 });
			assert.equal(await page.locator('#workspace-layout').count(), 0);

			assert.deepEqual(errors, [], `unexpected errors in workspace navigation: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('/actions executes form + KVRQ RPCs, ServerHandle, Vault, and fails closed on tampered cookies/payloads', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page, { ignoreConsoleErrors: true });

		try {
			await page.goto(`${testbed.url}/actions`, { waitUntil: 'networkidle' });
			await page.locator('#actions-page').waitFor();

			// Form submission
			await page.fill('#action-name', 'Ada');
			await page.fill('#action-message', 'Hello Kelva');
			await page.click('#action-submit');
			await page.waitForFunction(() => document.querySelector('#action-result')?.textContent?.trim() === 'saved:Ada:Hello Kelva', undefined, { timeout: 10_000 });

			// ServerHandle verify
			await page.click('#handle-verify');
			await page.waitForFunction(() => document.querySelector('#handle-result')?.textContent?.trim() === 'user:42:tester', undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#handle-error').textContent())?.trim(), '');

			// Vault read + inc
			await page.click('#vault-read');
			await page.waitForFunction(() => document.querySelector('#vault-result')?.textContent?.trim() === 'vault-secret:1', undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#vault-error').textContent())?.trim(), '');
			await page.click('#vault-inc');
			await page.waitForFunction(() => document.querySelector('#vault-result')?.textContent?.trim() === 'count:2', undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#vault-error').textContent())?.trim(), '');

			// Encrypted Vault cookie round-trip
			await page.fill('#cookie-input', 'secret-vault-value');
			await page.click('#cookie-set');
			await page.waitForFunction(() => document.querySelector('#cookie-result')?.textContent?.trim() === 'cookie:secret-vault-value', undefined, { timeout: 10_000 });
			await page.click('#cookie-read');
			await page.waitForFunction(() => document.querySelector('#cookie-result')?.textContent?.trim() === 'cookie:secret-vault-value', undefined, { timeout: 10_000 });

			// Tamper with kv_vault_cookie and verify fail-closed rejection
			const cookies = await context.cookies();
			const vaultCookie = cookies.find((c) => c.name === 'kv_vault_cookie');
			assert.ok(vaultCookie, 'expected kv_vault_cookie to be set');
			const tamperedSuffix = vaultCookie.value.endsWith('AAAA') ? 'BBBB' : 'AAAA';
			await context.addCookies([{ ...vaultCookie, value: `${vaultCookie.value.slice(0, -4)}${tamperedSuffix}` }]);

			await page.click('#cookie-read');
			await page.waitForFunction(() => (document.querySelector('#cookie-error')?.textContent?.trim().length ?? 0) > 0, undefined, { timeout: 10_000 });
			const cookieErr = (await page.locator('#cookie-error').textContent()) ?? '';
			assert.ok(cookieErr.length > 0, 'expected tampered Vault cookie to produce an error');

			// Direct tampered KVRQ RPC payload fails closed
			const tamperRes = await fetch(`${testbed.url}/_kv/rpc/verify_session`, {
				method: 'POST',
				headers: { 'content-type': 'application/octet-stream' },
				body: new Uint8Array([0x4b, 0x56, 0x52, 0x51, 0xff, 0xff, 0xde, 0xad, 0xbe, 0xef]),
			});
			assert.ok(tamperRes.status >= 400, `expected tampered KVRQ RPC to fail closed, got HTTP ${tamperRes.status}`);

			assert.deepEqual(errors, [], `unexpected errors on /actions: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('/actions?ttl=1 rejects expired ServerHandle and Vault tokens', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page, { ignoreConsoleErrors: true });

		try {
			await page.goto(`${testbed.url}/actions?ttl=1`, { waitUntil: 'networkidle' });
			await page.locator('#actions-page').waitFor();
			assert.equal((await page.locator('#actions-ttl').textContent())?.trim(), '1');

			await new Promise((r) => setTimeout(r, 2100));

			await page.click('#handle-verify');
			await page.waitForFunction(() => (document.querySelector('#handle-error')?.textContent?.trim().length ?? 0) > 0, undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#handle-result').textContent())?.trim(), 'failed');

			await page.click('#vault-read');
			await page.waitForFunction(() => (document.querySelector('#vault-error')?.textContent?.trim().length ?? 0) > 0, undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#vault-result').textContent())?.trim(), 'failed');

			assert.deepEqual(errors, [], `unexpected errors on /actions?ttl=1: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('serves precompressed br/zstd static assets under /_kv/* with immutable Cache-Control', async () => {
		const { testbed } = getEnv();
		const htmlRes = await fetch(`${testbed.url}/landing`, { headers: { 'accept-encoding': 'zstd, br, gzip' } });
		assert.equal(htmlRes.status, 200);
		const html = await htmlRes.text();
		const assetMatch = html.match(/\/_kv\/[^"'\s)]+\.(?:css|js)/);
		assert.ok(assetMatch, 'expected at least one /_kv/* asset reference in /landing HTML');

		const assetRes = await fetch(`${testbed.url}${assetMatch[0]}`, { headers: { 'accept-encoding': 'zstd, br, gzip' } });
		assert.equal(assetRes.status, 200);
		const cc = assetRes.headers.get('cache-control') ?? '';
		assert.match(cc, /immutable/i, `expected immutable Cache-Control on ${assetMatch[0]}, got: ${cc}`);
		const enc = assetRes.headers.get('content-encoding') ?? '';
		assert.match(enc, /^(br|zstd|gzip)$/, `expected precompressed content-encoding on ${assetMatch[0]}, got: ${JSON.stringify(enc)}`);
	});

	it('returns HTTP 404 for unknown Layer 2 SSR routes', async () => {
		const { testbed } = getEnv();
		const res = await fetch(`${testbed.url}/does-not-exist`);
		assert.equal(res.status, 404);
	});

	it('/actions executes <Form> single-round-trip req.revalidate(), expanded u32/unit actions, synchronous modifiers, and progressive no-JS POST + CSRF guard', async () => {
		const { testbed, browser } = getEnv();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);

		try {
			await page.goto(`${testbed.url}/actions`, { waitUntil: 'networkidle' });
			await page.locator('#actions-page').waitFor();

			// 1. Synchronous event modifiers (onSubmit$prevent and onClick$stop on first uncached dispatch)
			await page.click('#prevent-submit-btn');
			await page.waitForFunction(() => document.querySelector('#modifier-log')?.textContent?.trim() === 'submit-prevented', undefined, { timeout: 10_000 });
			assert.ok(page.url().endsWith('/actions'), `expected onSubmit$prevent to prevent navigation, got ${page.url()}`);

			await page.click('#stop-inner-btn');
			await page.waitForFunction(() => document.querySelector('#stop-inner-count')?.textContent?.trim() === '1', undefined, { timeout: 10_000 });
			assert.equal((await page.locator('#stop-outer-count').textContent())?.trim(), '0', 'expected onClick$stop to stop propagation to #stop-outer');

			// 2. <Form> JS KVRQ submission + single-round-trip req.revalidate()
			await page.click('#reset-revalidate-btn');
			await page.waitForFunction(
				() => document.querySelector('#unit-action-status')?.textContent?.trim() === 'reset:ok' && document.querySelector('#server-rendered-count')?.textContent?.trim() === '0',
				undefined,
				{ timeout: 10_000 },
			);

			let rpcRequests = 0;
			let extraActionsGets = 0;
			const revalidatedHeaders: string[] = [];
			const onReq = (req: import('playwright-core').Request): void => {
				const pathname = new URL(req.url()).pathname;
				if (pathname === '/_kv/rpc') {
					rpcRequests += 1;
				} else if (pathname === '/actions' && req.method() === 'GET') {
					extraActionsGets += 1;
				}
			};
			const onRes = (res: import('playwright-core').Response): void => {
				if (new URL(res.url()).pathname === '/_kv/rpc') {
					const hdr = res.headers()['x-kelva-revalidated'];
					if (hdr) {
						revalidatedHeaders.push(hdr);
					}
				}
			};
			page.on('request', onReq);
			page.on('response', onRes);

			await page.fill('#revalidate-note', 'single-flight-note');
			await page.fill('#revalidate-step', '4');
			await page.click('#revalidate-submit');

			await page.waitForFunction(
				() =>
					document.querySelector('#revalidate-rpc-result')?.textContent?.trim() === 'updated:single-flight-note:4' &&
					document.querySelector('#server-rendered-note')?.textContent?.trim() === 'single-flight-note' &&
					document.querySelector('#server-rendered-count')?.textContent?.trim() === '4',
				undefined,
				{ timeout: 10_000 },
			);
			page.off('request', onReq);
			page.off('response', onRes);

			assert.equal(rpcRequests, 1, `expected single /_kv/rpc request for <Form> mutation + revalidation, got ${rpcRequests}`);
			assert.equal(extraActionsGets, 0, `expected 0 follow-up GET /actions requests during single-round-trip revalidation, got ${extraActionsGets}`);
			assert.deepEqual(revalidatedHeaders, ['1'], 'expected x-kelva-revalidated: 1 on /_kv/rpc response');

			// 3. Unit action (u32 -> ()) discovered from extra_actions.rs via [view].actions directory scan
			await page.click('#unit-ping-btn');
			await page.waitForFunction(() => document.querySelector('#unit-action-status')?.textContent?.trim() === 'pinged:2', undefined, { timeout: 10_000 });

			// 4. Progressive no-JS application/x-www-form-urlencoded POST /_kv/rpc?id=... (303 See Other + 403 cross-site CSRF)
			const formAction = await page.locator('#revalidate-form').getAttribute('action');
			assert.ok(formAction?.startsWith('/_kv/rpc?id='), `expected progressive form action URL, got ${String(formAction)}`);

			const crossSiteRes = await fetch(`${testbed.url}${formAction}`, {
				method: 'POST',
				redirect: 'manual',
				headers: { 'content-type': 'application/x-www-form-urlencoded', 'sec-fetch-site': 'cross-site' },
				body: 'note=evil-note&step=99',
			});
			assert.equal(crossSiteRes.status, 403, `expected 403 on cross-site form POST, got ${crossSiteRes.status}`);

			const noJsRes = await fetch(`${testbed.url}${formAction}`, {
				method: 'POST',
				redirect: 'manual',
				headers: { 'content-type': 'application/x-www-form-urlencoded', origin: testbed.url, referer: `${testbed.url}/actions` },
				body: 'note=progressive-nojs-note&step=5',
			});
			assert.equal(noJsRes.status, 303, `expected 303 See Other on progressive form POST, got ${noJsRes.status}`);
			const redirectLoc = noJsRes.headers.get('location') ?? '';
			assert.ok(redirectLoc.endsWith('/actions'), `expected 303 redirect to /actions Referer, got ${redirectLoc}`);

			const refreshedHtml = await (await fetch(`${testbed.url}/actions`)).text();
			assert.ok(refreshedHtml.includes('progressive-nojs-note'), 'expected progressive form POST mutation in subsequent SSR HTML');
			assert.match(
				refreshedHtml,
				/<strong[^>]*\bid="server-rendered-count"[^>]*>(?:<!--[\s\S]*?-->|\s)*11(?:<!--[\s\S]*?-->|\s)*<\/strong>/,
				'expected cumulative server_count (4 + 2 + 5 = 11) in #server-rendered-count SSR HTML',
			);

			assert.deepEqual(errors, [], `unexpected errors on /actions new tests: ${errors.join('; ')}`);
		} finally {
			await context.close();
		}
	});

	it('resolves parameterized <AsyncBoundary> parent props on /stream and streams layout <AsyncBoundary> over x-kelva-stream soft navigation', async () => {
		const { testbed, browser } = getEnv();
		await testbed.resetGates();
		const context = await browser.newContext();
		const page = await context.newPage();
		const errors = attachPageErrorCollector(page);
		const streamNavPaths: string[] = [];
		page.on('request', (req) => {
			if (req.headers()['x-kelva-stream'] === '1') {
				streamNavPaths.push(new URL(req.url()).pathname);
			}
		});

		try {
			await page.goto(`${testbed.url}/stream`, { waitUntil: 'networkidle' });
			await page.locator('#stream-shell').waitFor();
			const reqId = (await page.locator('#stream-request-id').textContent())?.trim() ?? '';
			assert.match(reqId, /^req-\d+$/);

			// Parameterized <AsyncBoundary>: <ParamSlot topic={`topic:${props.requestId}`} multiplier={3} />
			await page.locator('#param-slot-content').waitFor({ timeout: 10_000 });
			assert.equal((await page.locator('#param-slot-topic').textContent())?.trim(), `topic:${reqId}`);
			assert.equal((await page.locator('#param-slot-summary').textContent())?.trim(), `loaded:topic:${reqId}:x3`);
			assert.equal((await page.locator('#param-slot-clicks').textContent())?.trim(), '3');

			await page.click('#param-slot-btn');
			await page.waitForFunction(() => document.querySelector('#param-slot-clicks')?.textContent?.trim() === '6', undefined, { timeout: 10_000 });

			// Soft navigate from /stream -> /workspace/a (mounting WorkspaceLayout at swap_depth=1 and streaming its layout <AsyncBoundary>)
			await page.click('#nav-workspace-a');
			await page.locator('#workspace-a-page').waitFor({ timeout: 10_000 });
			await page.locator('#workspace-async-banner').waitFor({ timeout: 10_000 });
			assert.ok(streamNavPaths.includes('/workspace/a'), `expected x-kelva-stream: 1 soft nav to /workspace/a, saw: ${streamNavPaths.join(', ')}`);
			assert.equal((await page.locator('#workspace-banner-badge').textContent())?.trim(), 'workspace-layout-async-ready');
			assert.equal((await page.locator('#workspace-banner-pings').textContent())?.trim(), '1');

			await page.click('#workspace-banner-ping');
			await page.waitForFunction(() => document.querySelector('#workspace-banner-pings')?.textContent?.trim() === '2', undefined, { timeout: 10_000 });

			// Soft navigate /workspace/a -> /workspace/b (swap_depth=2 keeps WorkspaceLayout and its resolved <AsyncBoundary> state alive)
			await page.click('#ws-a-to-b');
			await page.locator('#workspace-b-page').waitFor({ timeout: 10_000 });
			assert.equal((await page.locator('#workspace-banner-pings').textContent())?.trim(), '2');

			assert.deepEqual(errors, [], `unexpected errors in parameterized + layout AsyncBoundary test: ${errors.join('; ')}`);
		} finally {
			await testbed.resetGates();
			await context.close();
		}
	});
});
