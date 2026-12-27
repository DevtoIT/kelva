import type { Browser } from 'playwright-core';

import assert from 'node:assert/strict';
import { readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { attachPageErrorCollector, launchBrowser, serveStaticDir } from '../shared/env.ts';
import { buildTestbedMpa, buildTestbedSpa } from '../shared/testbed.ts';

describe('Layer 0 (MPA) and Layer 1 (SPA) browser behavior', () => {
	it('renders and hydrates Layer 0 MPA routes with reactive counter and MDX navigation', async () => {
		const distDir = await buildTestbedMpa();
		const server = await serveStaticDir(distDir, false);
		let browser: Browser | undefined;
		try {
			browser = await launchBrowser();
			const page = await browser.newPage();
			const errors = attachPageErrorCollector(page);

			await page.goto(server.url, { waitUntil: 'networkidle' });
			await page.locator('#mpa-page').waitFor();
			assert.equal((await page.locator('#mpa-count').textContent())?.trim(), '0');
			assert.equal((await page.locator('#mpa-doubled').textContent())?.trim(), '0');

			await page.click('#mpa-inc');
			await page.click('#mpa-inc');
			assert.equal((await page.locator('#mpa-count').textContent())?.trim(), '2');
			assert.equal((await page.locator('#mpa-doubled').textContent())?.trim(), '4');

			await page.click('#mpa-to-about');
			await page.waitForURL('**/about/**');
			await page.locator('#mpa-back-home').waitFor();

			await page.click('#mpa-back-home');
			await page.locator('#mpa-page').waitFor();
			assert.deepEqual(errors, [], `unexpected Layer 0 page errors: ${errors.join('; ')}`);
		} finally {
			await browser?.close();
			await server.close();
		}
	});

	it('preserves layout state across Layer 1 SPA client routing and handles 404 fallback', async () => {
		const distDir = await buildTestbedSpa();
		const server = await serveStaticDir(distDir, true);
		let browser: Browser | undefined;
		try {
			browser = await launchBrowser();
			const page = await browser.newPage();
			const errors = attachPageErrorCollector(page);

			await page.goto(server.url, { waitUntil: 'networkidle' });
			await page.locator('#spa-layout').waitFor();
			await page.locator('#spa-home').waitFor();

			await page.fill('#spa-layout-note', 'persisted-across-spa-nav');
			await page.click('#spa-inc');
			assert.equal((await page.locator('#spa-count').textContent())?.trim(), '1');
			assert.equal((await page.locator('#spa-doubled').textContent())?.trim(), '2');

			await page.click('#spa-nav-about');
			await page.locator('#spa-about').waitFor();
			assert.equal(await page.locator('#spa-layout-note').inputValue(), 'persisted-across-spa-nav');

			await page.click('#spa-nav-missing');
			await page.locator('#spa-not-found').waitFor();
			const missingPath = await page.locator('#spa-missing-path').textContent();
			assert.ok(missingPath && missingPath.length > 0, 'expected #spa-missing-path to show missing route');
			assert.equal(await page.locator('#spa-layout-note').inputValue(), 'persisted-across-spa-nav');

			await page.click('#spa-404-home');
			await page.locator('#spa-home').waitFor();
			assert.deepEqual(errors, [], `unexpected Layer 1 page errors: ${errors.join('; ')}`);
		} finally {
			await browser?.close();
			await server.close();
		}
	});

	it('supports createContext/useContext, Portal, ErrorBoundary, reactive MaybeSignal <Link>, and client lazy$() code splitting in Layer 1 SPA', async () => {
		const distDir = await buildTestbedSpa();
		const assetFiles = await readdir(join(distDir, 'assets'));
		const jsChunks = assetFiles.filter((f) => f.endsWith('.js'));
		assert.ok(jsChunks.length >= 3, `expected split JS chunks in spa/dist/assets (routes + lazy$ chunk), saw: ${jsChunks.join(', ')}`);

		const server = await serveStaticDir(distDir, true);
		let browser: Browser | undefined;
		try {
			browser = await launchBrowser();
			const page = await browser.newPage();
			const errors = attachPageErrorCollector(page);

			await page.goto(server.url, { waitUntil: 'networkidle' });
			await page.locator('#spa-home').waitFor();

			// 1. createContext / useContext
			assert.equal((await page.locator('#spa-theme-value').textContent())?.trim(), 'light');
			assert.equal(await page.locator('#spa-layout').getAttribute('data-theme'), 'light');
			await page.click('#spa-theme-toggle');
			assert.equal((await page.locator('#spa-theme-value').textContent())?.trim(), 'dark');
			assert.equal(await page.locator('#spa-layout').getAttribute('data-theme'), 'dark');

			// 2. Portal mounting into external #spa-portal-root and reacting to context signal
			assert.equal(await page.locator('#spa-portal-root #spa-portal-modal').count(), 0);
			await page.click('#spa-portal-toggle');
			await page.locator('#spa-portal-root #spa-portal-modal').waitFor();
			assert.equal(await page.locator('#app #spa-portal-modal').count(), 0, 'expected Portal content outside #app');
			assert.equal((await page.locator('#spa-portal-theme').textContent())?.trim(), 'dark');
			await page.click('#spa-portal-toggle');
			assert.equal(await page.locator('#spa-portal-root #spa-portal-modal').count(), 0);

			// 3. ErrorBoundary catch and reset recovery
			await page.locator('#spa-boundary-ok').waitFor();
			await page.click('#spa-trigger-crash');
			await page.locator('#spa-error-fallback').waitFor();
			assert.equal((await page.locator('#spa-error-message').textContent())?.trim(), 'spa-boundary-boom');
			assert.equal(await page.locator('#spa-boundary-ok').count(), 0);
			await page.click('#spa-error-reset');
			await page.locator('#spa-boundary-ok').waitFor();
			assert.equal(await page.locator('#spa-error-fallback').count(), 0);

			// 4. Client lazy$() split chunk loading on demand with captured signal state
			await page.click('#spa-inc');
			const loadedScriptsAfterIdle: string[] = [];
			page.on('request', (req) => {
				const pathname = new URL(req.url()).pathname;
				if (pathname.endsWith('.js')) {
					loadedScriptsAfterIdle.push(pathname);
				}
			});
			await page.click('#spa-lazy-btn');
			await page.waitForFunction(() => document.querySelector('#spa-lazy-result')?.textContent?.trim() === 'lazy-split:alpha-segment-01:zulu-segment-26:2951:count=1', undefined, {
				timeout: 10_000,
			});
			assert.ok(loadedScriptsAfterIdle.length >= 1, `expected split lazy$() chunk to load on click, saw requests: ${loadedScriptsAfterIdle.join(', ')}`);

			// 5. Reactive MaybeSignal <Link> props
			assert.equal(await page.locator('#spa-reactive-link').getAttribute('href'), '/about?tab=alpha');
			await page.click('#spa-update-link');
			assert.equal(await page.locator('#spa-reactive-link').getAttribute('href'), '/about?tab=beta');
			await page.click('#spa-reactive-link');
			await page.waitForURL('**/about?tab=beta');
			await page.locator('#spa-about').waitFor();

			assert.deepEqual(errors, [], `unexpected Layer 1 SPA primitives errors: ${errors.join('; ')}`);
		} finally {
			await browser?.close();
			await server.close();
		}
	});
});
