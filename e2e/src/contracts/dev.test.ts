import type { Browser } from 'playwright-core';

import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { attachPageErrorCollector, exeName, getFreePort, launchBrowser, resolveKelvacBin, runCmd, spawnManaged, waitForHttp } from '../shared/env.ts';
import { CARGO_TARGET_DIR, linkLocalWebDeps, patchLocalCargoDeps, VITE_BIN } from '../shared/scaffold.ts';

describe('kelvac dev live reload contract', () => {
	it('updates TSX markup and CSS styles live in Chromium without server restart', async () => {
		const tmp = await mkdtemp(join(tmpdir(), 'kelva-dev-live-'));
		const appDir = join(tmp, 'dev-demo');
		try {
			const kelvac = resolveKelvacBin();
			const scaffoldRes = await runCmd(kelvac, ['new', appDir, '--layer', 'layer2', '--assets', 'self-hosted', '--pm', 'pnpm', '--tasks', 'makefile', '--styling', 'css', '--yes']);
			assert.equal(scaffoldRes.code, 0, `kelvac new failed:\n${scaffoldRes.stderr}\n${scaffoldRes.stdout}`);

			const webDir = join(appDir, 'web');
			const serverDir = join(appDir, 'server');
			const cargoTomlPath = join(serverDir, 'Cargo.toml');
			await linkLocalWebDeps(webDir);
			await patchLocalCargoDeps(serverDir);

			// Pre-build compiler artifacts, frontend bundle, and Rust server binary so kelvac dev starts quickly.
			const initBuild = await runCmd(kelvac, ['build'], { cwd: appDir, timeoutMs: 60_000 });
			assert.equal(initBuild.code, 0, `initial kelvac build failed:\n${initBuild.stderr}`);

			const viteBuild = await runCmd(VITE_BIN, ['build'], { cwd: webDir, timeoutMs: 60_000 });
			assert.equal(viteBuild.code, 0, `initial vite build failed:\n${viteBuild.stderr}`);

			const cargoBuild = await runCmd('cargo', ['build', '--manifest-path', cargoTomlPath], { cwd: appDir, env: { ...process.env, CARGO_TARGET_DIR }, timeoutMs: 120_000 });
			assert.equal(cargoBuild.code, 0, `cargo build failed:\n${cargoBuild.stderr}`);

			const serverBin = join(CARGO_TARGET_DIR, 'debug', exeName('dev_demo_server'));
			const devPort = await getFreePort();
			const backendPort = await getFreePort();

			// Configure kelva.toml [dev] to run the prebuilt backend binary and vite --watch.
			const kelvaTomlPath = join(appDir, 'kelva.toml');
			const rawKelvaToml = await readFile(kelvaTomlPath, 'utf8');
			const updatedKelvaToml = rawKelvaToml
				.replace(/^port = \d+$/m, `port = ${devPort}`)
				.replace(/^backend_port = \d+$/m, `backend_port = ${backendPort}`)
				.replace(/^backend_cmd = \[.*\]$/m, `backend_cmd = [${JSON.stringify(serverBin)}]`)
				.replace(/^frontend_cmd = \[.*\]$/m, `frontend_cmd = [${JSON.stringify(VITE_BIN)}, "build", "--watch", ${JSON.stringify(webDir)}]`);
			await writeFile(kelvaTomlPath, updatedKelvaToml, 'utf8');

			const devProc = spawnManaged(kelvac, ['dev', '--poll-ms', '100', '--port', String(devPort), '--backend-port', String(backendPort)], {
				cwd: appDir,
				env: { ...process.env, CARGO_TARGET_DIR },
			});
			let browser: Browser | undefined;
			try {
				const devUrl = `http://127.0.0.1:${devPort}/`;
				await waitForHttp(devUrl, { timeoutMs: 25_000, logs: devProc.logs });

				browser = await launchBrowser();
				const page = await browser.newPage();
				const errors = attachPageErrorCollector(page);
				await page.goto(devUrl, { waitUntil: 'networkidle' });

				// 1. Modify TSX route on disk and verify live update in browser.
				const routeFile = join(webDir, 'src/routes/index.tsx');
				const origTsx = await readFile(routeFile, 'utf8');
				const marker = 'LIVE_RELOAD_TSX_MARKER_9472';
				const updatedTsx = origTsx.replace(/<CounterCard([^>]*)\/>/, `<div><p id="live-marker">${marker}</p><CounterCard$1/></div>`);
				assert.notEqual(updatedTsx, origTsx, 'expected index.tsx to contain <CounterCard ... />');
				await writeFile(routeFile, updatedTsx, 'utf8');

				await page.waitForFunction((expected: string) => document.body.textContent?.includes(expected) ?? false, marker, { timeout: 15_000 });

				// 2. Modify CSS on disk and verify live style update without full reload.
				await page.evaluate(() => {
					(window as unknown as { __devCssToken?: string }).__devCssToken = 'alive';
				});
				const cssFile = join(webDir, 'src/style.css');
				const origCss = await readFile(cssFile, 'utf8');
				await writeFile(cssFile, `${origCss}\nbody { background-color: rgb(18, 52, 86) !important; }\n`, 'utf8');

				await page.waitForFunction(() => getComputedStyle(document.body).backgroundColor === 'rgb(18, 52, 86)', undefined, { timeout: 15_000 });
				const tokenAfterCss = await page.evaluate(() => (window as unknown as { __devCssToken?: string }).__devCssToken);
				assert.equal(tokenAfterCss, 'alive', 'expected CSS live update without full page reload');
				assert.deepEqual(errors, [], `unexpected page errors during dev live reload: ${errors.join('; ')}`);
			} finally {
				await browser?.close();
				await devProc.stop();
			}
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});
});
