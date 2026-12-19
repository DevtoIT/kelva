import type { Browser } from 'playwright-core';

import assert from 'node:assert/strict';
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
});
