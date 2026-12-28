import type { Browser } from 'playwright-core';

import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm, symlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { attachPageErrorCollector, exeName, getFreePort, launchBrowser, REPO_ROOT, resolveKelvacBin, runCmd, serveStaticDir, spawnManaged, waitForHttp } from '../shared/env.ts';
import { CARGO_TARGET_DIR, linkLocalWebDeps, patchLocalCargoDeps, VITE_BIN } from '../shared/scaffold.ts';

const CREATE_KELVA_BIN = join(REPO_ROOT, 'packages/create-kelva/dist/index.js');
const KELVAC_NPM_BIN = join(REPO_ROOT, 'packages/kelvac/dist/index.js');
const TSC_BIN = join(REPO_ROOT, 'node_modules/.bin/tsc');
const SITE_WEB_NM = join(REPO_ROOT, 'apps/site/web/node_modules');

let resolvedBiomeBinPromise: Promise<string> | undefined;

function resolveBiomeBin(): Promise<string> {
	resolvedBiomeBinPromise ??= (async () => {
		if (process.env.BIOME_BIN) {
			return process.env.BIOME_BIN;
		}
		const localBin = join(REPO_ROOT, 'node_modules/.bin/biome');
		if (existsSync(localBin)) {
			return localBin;
		}
		try {
			const res = await runCmd('mise', ['which', 'biome'], { cwd: REPO_ROOT, timeoutMs: 5000 });
			const candidate = res.stdout.trim();
			if (res.code === 0 && candidate.length > 0 && existsSync(candidate)) {
				return candidate;
			}
		} catch {
			// Fall back to PATH lookup.
		}
		return 'biome';
	})();
	return resolvedBiomeBinPromise;
}

async function linkExtraWebDeps(webDir: string, tailwind = false): Promise<void> {
	const nmDir = join(webDir, 'node_modules');
	await symlink(join(REPO_ROOT, 'node_modules/@types'), join(nmDir, '@types'), 'dir');
	if (tailwind) {
		await symlink(join(SITE_WEB_NM, '@tailwindcss'), join(nmDir, '@tailwindcss'), 'dir');
		await symlink(join(SITE_WEB_NM, 'tailwindcss'), join(nmDir, 'tailwindcss'), 'dir');
	}
}

async function assertBiomeCheck(cwd: string, label: string): Promise<void> {
	const biomeBin = await resolveBiomeBin();
	const res = await runCmd(biomeBin, ['check', '.'], { cwd, timeoutMs: 30_000 });
	assert.equal(res.code, 0, `biome check failed (${label}):\n${res.stderr}\n${res.stdout}`);
}

async function assertTscCheck(cwd: string, label: string): Promise<void> {
	const res = await runCmd(TSC_BIN, ['--noEmit'], { cwd, timeoutMs: 30_000 });
	assert.equal(res.code, 0, `tsc --noEmit failed (${label}):\n${res.stderr}\n${res.stdout}`);
}

async function assertRustLint(appDir: string, cargoEnv: NodeJS.ProcessEnv, label: string): Promise<void> {
	const manifestPath = join(appDir, 'server/Cargo.toml');
	const fmtRes = await runCmd('cargo', ['fmt', '--manifest-path', manifestPath, '--check'], { cwd: appDir, env: cargoEnv, timeoutMs: 30_000 });
	assert.equal(fmtRes.code, 0, `cargo fmt --check failed (${label}):\n${fmtRes.stderr}\n${fmtRes.stdout}`);

	const clippyRes = await runCmd('cargo', ['clippy', '--manifest-path', manifestPath, '--all-targets', '--', '-D', 'warnings'], { cwd: appDir, env: cargoEnv, timeoutMs: 120_000 });
	assert.equal(clippyRes.code, 0, `cargo clippy failed (${label}):\n${clippyRes.stderr}\n${clippyRes.stdout}`);
}

describe('kelvac new and create-kelva scaffolding contracts', () => {
	it('scaffolds, lints, typechecks, builds, and loads Layer 0 (MPA) via create-kelva', async () => {
		const tmp = await mkdtemp(join(tmpdir(), 'kelva-scaffold-l0-'));
		const appDir = join(tmp, 'demo-mpa');
		try {
			const kelvac = resolveKelvacBin();
			const scaffoldRes = await runCmd(process.execPath, [CREATE_KELVA_BIN, appDir, '--layer', 'layer0', '--pm', 'pnpm', '--tasks', 'package-json', '--styling', 'css', '--yes'], {
				env: { ...process.env, KELVAC_BIN: kelvac },
			});
			assert.equal(scaffoldRes.code, 0, `create-kelva layer0 failed:\n${scaffoldRes.stderr}\n${scaffoldRes.stdout}`);
			assert.ok(existsSync(join(appDir, 'package.json')));
			assert.ok(existsSync(join(appDir, 'vite.config.ts')));
			assert.ok(!existsSync(join(appDir, 'mise.toml')));
			assert.ok(!existsSync(join(appDir, 'Makefile')));

			await linkLocalWebDeps(appDir);
			await linkExtraWebDeps(appDir);
			await assertBiomeCheck(appDir, 'layer0-css');
			await assertTscCheck(appDir, 'layer0-css');

			const buildRes = await runCmd(VITE_BIN, ['build'], { cwd: appDir, timeoutMs: 60_000 });
			assert.equal(buildRes.code, 0, `vite build layer0 failed:\n${buildRes.stderr}\n${buildRes.stdout}`);
			assert.ok(existsSync(join(appDir, 'dist/index.html')));

			const server = await serveStaticDir(join(appDir, 'dist'), false);
			let browser: Browser | undefined;
			try {
				browser = await launchBrowser();
				const page = await browser.newPage();
				const errors = attachPageErrorCollector(page);

				await page.goto(server.url, { waitUntil: 'networkidle' });
				const heading = await page.locator('h1').first().textContent();
				assert.ok(heading && heading.trim().length > 0, 'expected non-empty h1 on Layer 0 MPA');
				assert.deepEqual(errors, [], `unexpected page errors: ${errors.join('; ')}`);
			} finally {
				await browser?.close();
				await server.close();
			}
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});

	it('scaffolds, lints, typechecks, builds, and loads Layer 1 (SPA) via kelvac new', async () => {
		const tmp = await mkdtemp(join(tmpdir(), 'kelva-scaffold-l1-'));
		const appDir = join(tmp, 'demo-spa');
		try {
			const kelvac = resolveKelvacBin();
			const scaffoldRes = await runCmd(kelvac, ['new', appDir, '--layer', 'layer1', '--pm', 'pnpm', '--tasks', 'makefile', '--styling', 'css', '--yes']);
			assert.equal(scaffoldRes.code, 0, `kelvac new layer1 failed:\n${scaffoldRes.stderr}\n${scaffoldRes.stdout}`);
			assert.ok(existsSync(join(appDir, 'package.json')));
			assert.ok(existsSync(join(appDir, 'Makefile')));

			await linkLocalWebDeps(appDir);
			await linkExtraWebDeps(appDir);
			await assertBiomeCheck(appDir, 'layer1-css');
			await assertTscCheck(appDir, 'layer1-css');

			const buildRes = await runCmd(VITE_BIN, ['build'], { cwd: appDir, timeoutMs: 60_000 });
			assert.equal(buildRes.code, 0, `vite build layer1 failed:\n${buildRes.stderr}\n${buildRes.stdout}`);
			assert.ok(existsSync(join(appDir, 'dist/index.html')));

			const server = await serveStaticDir(join(appDir, 'dist'), true);
			let browser: Browser | undefined;
			try {
				browser = await launchBrowser();
				const page = await browser.newPage();
				const errors = attachPageErrorCollector(page);

				await page.goto(server.url, { waitUntil: 'networkidle' });
				const heading = await page.locator('h1').first().textContent();
				assert.ok(heading && heading.trim().length > 0, 'expected non-empty h1 on Layer 1 SPA');

				const aboutLink = page.locator('a[href="/about"]').first();
				assert.ok((await aboutLink.count()) > 0, 'expected /about link on Layer 1 SPA');
				await aboutLink.click();
				await page.waitForURL('**/about');
				assert.deepEqual(errors, [], `unexpected page errors: ${errors.join('; ')}`);
			} finally {
				await browser?.close();
				await server.close();
			}
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});

	it('scaffolds, lints, typechecks, builds, and loads Layer 2 (SSR) across self-hosted, embedded, and cdn asset modes', async () => {
		const kelvac = resolveKelvacBin();
		const assetModes = ['self-hosted', 'embedded', 'cdn'] as const;

		for (const assetMode of assetModes) {
			const tmp = await mkdtemp(join(tmpdir(), `kelva-scaffold-l2-${assetMode}-`));
			const appDir = join(tmp, `demo-${assetMode}`);
			try {
				const scaffoldRes = await runCmd(kelvac, ['new', appDir, '--layer', 'layer2', '--assets', assetMode, '--pm', 'pnpm', '--tasks', 'makefile', '--styling', 'css', '--yes']);
				assert.equal(scaffoldRes.code, 0, `kelvac new layer2 (${assetMode}) failed:\n${scaffoldRes.stderr}\n${scaffoldRes.stdout}`);
				assert.ok(existsSync(join(appDir, 'kelva.toml')));
				assert.ok(existsSync(join(appDir, 'package.json')), 'expected root package.json for Layer 2 makefile');
				assert.ok(existsSync(join(appDir, 'pnpm-workspace.yaml')), 'expected pnpm-workspace.yaml for Layer 2 pnpm');
				assert.ok(existsSync(join(appDir, 'biome.json')), 'expected root biome.json for Layer 2 makefile');
				assert.ok(!existsSync(join(appDir, 'web/biome.json')), 'did not expect web/biome.json when using root package.json');
				assert.ok(existsSync(join(appDir, 'server/Cargo.toml')));
				assert.ok(existsSync(join(appDir, 'rust-toolchain.toml')), 'expected rust-toolchain.toml even with --tasks makefile');
				assert.ok(existsSync(join(appDir, 'web/src/routes/404.tsx')), 'expected web/src/routes/404.tsx in Layer 2');

				const rootPkg = JSON.parse(await readFile(join(appDir, 'package.json'), 'utf8')) as { scripts?: Record<string, string>; devDependencies?: Record<string, string> };
				assert.equal(rootPkg.scripts, undefined, 'expected no scripts in root package.json for makefile mode');
				assert.match(rootPkg.devDependencies?.['@kelva/kelvac'] ?? '', /^\^\d+\.\d+\.\d+/);
				assert.ok(rootPkg.devDependencies?.['@biomejs/biome'], 'expected @biomejs/biome in root package.json');

				const webPkg = JSON.parse(await readFile(join(appDir, 'web/package.json'), 'utf8')) as { devDependencies?: Record<string, string> };
				assert.equal(webPkg.devDependencies?.['@kelva/kelvac'], undefined, 'did not expect @kelva/kelvac in web/package.json');
				assert.equal(webPkg.devDependencies?.['@biomejs/biome'], undefined, 'did not expect @biomejs/biome in web/package.json');

				const kelvaToml = await readFile(join(appDir, 'kelva.toml'), 'utf8');
				assert.match(kelvaToml, /actions = \["server\/src"\]/);
				assert.match(kelvaToml, /css_watch = \["web\/src"\]/);

				const viteConfig = await readFile(join(appDir, 'web/vite.config.ts'), 'utf8');
				assert.match(viteConfig, /kelva\(\{ mode: 'ssr', config: '\.\.\/kelva\.toml' \}\)/);

				const makefile = await readFile(join(appDir, 'Makefile'), 'utf8');
				assert.match(makefile, /\.DEFAULT_GOAL := build/);
				assert.match(makefile, /^kelvac-check:\n\tpnpm exec kelvac check$/m);
				assert.match(makefile, /^dev:\n\tpnpm exec kelvac dev$/m);
				assert.match(makefile, /^lint-fix:/m);
				assert.match(makefile, /^build: client-build server-build$/m);

				const cargoToml = await readFile(join(appDir, 'server/Cargo.toml'), 'utf8');
				assert.match(cargoToml, /\[profile\.release\]/);

				const mainRs = await readFile(join(appDir, 'server/src/main.rs'), 'utf8');
				assert.match(mainRs, /\.default_head\(/);
				if (assetMode === 'self-hosted') {
					assert.match(mainRs, /KELVA_STATIC_DIR/);
					assert.match(mainRs, /\.static_dir\(/);
				} else if (assetMode === 'embedded') {
					assert.match(mainRs, /static_assets!\(/);
				} else {
					assert.match(mainRs, /AssetConfig::from_env_or\(/);
				}

				await linkLocalWebDeps(join(appDir, 'web'));
				await linkExtraWebDeps(join(appDir, 'web'));
				await patchLocalCargoDeps(join(appDir, 'server'));

				const kelvacBuild = await runCmd(kelvac, ['--json', 'build'], { cwd: appDir, timeoutMs: 60_000 });
				assert.equal(kelvacBuild.code, 0, `kelvac build (${assetMode}) failed:\n${kelvacBuild.stderr}\n${kelvacBuild.stdout}`);

				await assertBiomeCheck(appDir, `layer2-${assetMode}`);
				await assertTscCheck(join(appDir, 'web'), `layer2-${assetMode}`);

				const viteBuild = await runCmd(VITE_BIN, ['build'], { cwd: join(appDir, 'web'), timeoutMs: 60_000 });
				assert.equal(viteBuild.code, 0, `vite build (${assetMode}) failed:\n${viteBuild.stderr}\n${viteBuild.stdout}`);

				const cargoEnv = { ...process.env, CARGO_TARGET_DIR };
				await assertRustLint(appDir, cargoEnv, `layer2-${assetMode}`);

				const cargoBuild = await runCmd('cargo', ['build', '--manifest-path', join(appDir, 'server/Cargo.toml')], { cwd: appDir, env: cargoEnv, timeoutMs: 120_000 });
				assert.equal(cargoBuild.code, 0, `cargo build (${assetMode}) failed:\n${cargoBuild.stderr}\n${cargoBuild.stdout}`);

				const binName = exeName(`demo_${assetMode.replaceAll('-', '_')}_server`);
				const binPath = join(CARGO_TARGET_DIR, 'debug', binName);

				// Verify local browser rendering for all modes (including cdn debug fallback when KELVA_ASSET_BASE is unset).
				const port = await getFreePort();
				const localEnv: NodeJS.ProcessEnv = { ...process.env, PORT: String(port) };
				delete localEnv.KELVA_ASSET_BASE;
				const proc = spawnManaged(binPath, [], { cwd: appDir, env: localEnv });
				let browser: Browser | undefined;
				try {
					const baseUrl = `http://127.0.0.1:${port}`;
					await waitForHttp(baseUrl, { timeoutMs: 15_000, logs: proc.logs });
					browser = await launchBrowser();
					const page = await browser.newPage();
					const errors = attachPageErrorCollector(page);
					const failedAssets: string[] = [];
					page.on('response', (response) => {
						if (new URL(response.url()).pathname.startsWith('/_kv/') && response.status() >= 400) {
							failedAssets.push(`${response.status()} ${response.url()}`);
						}
					});

					await page.goto(baseUrl, { waitUntil: 'networkidle' });
					const bodyText = await page.locator('body').textContent();
					assert.match(bodyText ?? '', /Rendered on Rust \+ Hyper/i);
					assert.deepEqual(failedAssets, [], `unexpected failed /_kv/* assets (${assetMode}): ${failedAssets.join('; ')}`);
					assert.deepEqual(errors, [], `unexpected page errors (${assetMode}): ${errors.join('; ')}`);
				} finally {
					await browser?.close();
					await proc.stop();
				}

				if (assetMode === 'cdn') {
					const cdnPort = await getFreePort();
					const cdnBase = 'https://cdn.test.invalid/_kv/';
					const cdnProc = spawnManaged(binPath, [], { cwd: appDir, env: { ...process.env, PORT: String(cdnPort), KELVA_ASSET_BASE: cdnBase } });
					try {
						const res = await waitForHttp(`http://127.0.0.1:${cdnPort}`, { timeoutMs: 15_000, logs: cdnProc.logs });
						const html = await res.text();
						assert.match(html, /Rendered on Rust \+ Hyper/i);
						assert.ok(html.includes(cdnBase), `expected CDN asset base ${cdnBase} in rendered HTML`);
					} finally {
						await cdnProc.stop();
					}
				}
			} finally {
				await rm(tmp, { recursive: true, force: true });
			}
		}
	});

	it('scaffolds, lints, and typechecks Tailwind, mise, and package-json variants', async () => {
		const kelvac = resolveKelvacBin();
		const tmp = await mkdtemp(join(tmpdir(), 'kelva-scaffold-variants-'));
		try {
			const l0TwDir = join(tmp, 'demo-l0-tw');
			const l0Res = await runCmd(kelvac, ['new', l0TwDir, '--layer', 'layer0', '--pm', 'pnpm', '--tasks', 'mise', '--styling', 'tailwind', '--yes']);
			assert.equal(l0Res.code, 0, `kelvac new layer0 tailwind failed:\n${l0Res.stderr}\n${l0Res.stdout}`);
			assert.ok(existsSync(join(l0TwDir, 'mise.toml')));
			await linkLocalWebDeps(l0TwDir);
			await linkExtraWebDeps(l0TwDir, true);
			await assertBiomeCheck(l0TwDir, 'layer0-tailwind');
			await assertTscCheck(l0TwDir, 'layer0-tailwind');

			const l2TwDir = join(tmp, 'demo-l2-tw');
			const l2Res = await runCmd(kelvac, ['new', l2TwDir, '--layer', 'layer2', '--pm', 'pnpm', '--tasks', 'mise', '--styling', 'tailwind', '--yes']);
			assert.equal(l2Res.code, 0, `kelvac new layer2 tailwind failed:\n${l2Res.stderr}\n${l2Res.stdout}`);
			const miseToml = await readFile(join(l2TwDir, 'mise.toml'), 'utf8');
			assert.match(miseToml, /npm\.package_manager = "pnpm"/);
			assert.match(miseToml, /"npm:@kelva\/kelvac" = "\d+\.\d+\.\d+"/);
			assert.match(miseToml, /depends = \["client:build", "server:build"\]/);
			assert.ok(!existsSync(join(l2TwDir, 'package.json')), 'did not expect root package.json for Layer 2 mise');
			assert.ok(existsSync(join(l2TwDir, 'web/biome.json')));
			assert.ok(existsSync(join(l2TwDir, 'rust-toolchain.toml')));

			await linkLocalWebDeps(join(l2TwDir, 'web'));
			await linkExtraWebDeps(join(l2TwDir, 'web'), true);
			const kelvacBuild = await runCmd(kelvac, ['--json', 'build'], { cwd: l2TwDir, timeoutMs: 60_000 });
			assert.equal(kelvacBuild.code, 0, `kelvac build layer2 tailwind failed:\n${kelvacBuild.stderr}\n${kelvacBuild.stdout}`);
			await assertBiomeCheck(join(l2TwDir, 'web'), 'layer2-tailwind');
			await assertTscCheck(join(l2TwDir, 'web'), 'layer2-tailwind');

			const l2PkgDir = join(tmp, 'demo-l2-pkg');
			const l2PkgRes = await runCmd(kelvac, ['new', l2PkgDir, '--layer', 'layer2', '--pm', 'npm', '--tasks', 'package-json', '--styling', 'css', '--yes']);
			assert.equal(l2PkgRes.code, 0, `kelvac new layer2 package-json failed:\n${l2PkgRes.stderr}\n${l2PkgRes.stdout}`);
			assert.ok(!existsSync(join(l2PkgDir, 'mise.toml')));
			assert.ok(!existsSync(join(l2PkgDir, 'Makefile')));
			assert.ok(!existsSync(join(l2PkgDir, 'pnpm-workspace.yaml')));
			assert.ok(existsSync(join(l2PkgDir, 'biome.json')));
			const rootPkg = JSON.parse(await readFile(join(l2PkgDir, 'package.json'), 'utf8')) as {
				workspaces?: string[];
				scripts?: Record<string, string>;
				devDependencies?: Record<string, string>;
			};
			assert.deepEqual(rootPkg.workspaces, ['web']);
			assert.equal(rootPkg.scripts?.dev, 'kelvac dev');
			assert.equal(rootPkg.scripts?.['kelvac:build'], 'kelvac build');
			assert.match(rootPkg.devDependencies?.['@kelva/kelvac'] ?? '', /^\^\d+\.\d+\.\d+/);
			assert.ok(rootPkg.devDependencies?.['@biomejs/biome']);
			await assertBiomeCheck(l2PkgDir, 'layer2-package-json');
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});

	it('enforces CLI flags, --json/--verbose/--quiet, --git, and create-kelva forwarding', async () => {
		const kelvac = resolveKelvacBin();
		const tmp = await mkdtemp(join(tmpdir(), 'kelva-scaffold-cli-'));
		try {
			// create-kelva forwards --version without prepending 'new'.
			const verRes = await runCmd(process.execPath, [CREATE_KELVA_BIN, '--version'], { env: { ...process.env, KELVAC_BIN: kelvac } });
			assert.equal(verRes.code, 0, `create-kelva --version failed:\n${verRes.stderr}\n${verRes.stdout}`);
			assert.match(verRes.stdout, /kelvac/i);

			// create-kelva ENOENT includes resolved bin path and KELVAC_BIN hint.
			const missingBin = join(tmp, 'missing-kelvac');
			const enoentRes = await runCmd(process.execPath, [CREATE_KELVA_BIN, '--version'], { env: { ...process.env, KELVAC_BIN: missingBin } });
			assert.notEqual(enoentRes.code, 0);
			assert.ok(enoentRes.stderr.includes(missingBin), `expected binary path in ENOENT stderr: ${enoentRes.stderr}`);
			assert.ok(enoentRes.stderr.includes('KELVAC_BIN'), `expected KELVAC_BIN hint in ENOENT stderr: ${enoentRes.stderr}`);

			// @kelva/kelvac forwards arguments directly and reports ENOENT with KELVAC_BIN hint.
			const kelvacNpmVer = await runCmd(process.execPath, [KELVAC_NPM_BIN, '--version'], { env: { ...process.env, KELVAC_BIN: kelvac } });
			assert.equal(kelvacNpmVer.code, 0, `@kelva/kelvac --version failed:\n${kelvacNpmVer.stderr}\n${kelvacNpmVer.stdout}`);
			assert.match(kelvacNpmVer.stdout, /kelvac/i);

			const kelvacNpmEnoent = await runCmd(process.execPath, [KELVAC_NPM_BIN, '--version'], { env: { ...process.env, KELVAC_BIN: missingBin } });
			assert.notEqual(kelvacNpmEnoent.code, 0);
			assert.ok(kelvacNpmEnoent.stderr.includes(missingBin), `expected binary path in ENOENT stderr: ${kelvacNpmEnoent.stderr}`);
			assert.ok(kelvacNpmEnoent.stderr.includes('KELVAC_BIN'), `expected KELVAC_BIN hint in ENOENT stderr: ${kelvacNpmEnoent.stderr}`);

			// --backend / --assets without --layer layer2 errors cleanly.
			const badAssets = await runCmd(kelvac, ['new', join(tmp, 'bad-assets'), '--assets', 'cdn', '--yes']);
			assert.notEqual(badAssets.code, 0);
			assert.match(badAssets.stderr, /--assets.*--layer layer2/);

			const badBackend = await runCmd(kelvac, ['new', join(tmp, 'bad-backend'), '--layer', 'layer0', '--backend', 'rust-hyper', '--yes']);
			assert.notEqual(badBackend.code, 0);
			assert.match(badBackend.stderr, /--backend.*--layer layer2/);

			// --json emits structured output.
			const jsonDir = join(tmp, 'json-app');
			const jsonRes = await runCmd(kelvac, ['--json', 'new', jsonDir, '--layer', 'layer0', '--yes']);
			assert.equal(jsonRes.code, 0, `kelvac --json new failed:\n${jsonRes.stderr}\n${jsonRes.stdout}`);
			const parsed = JSON.parse(jsonRes.stdout) as { ok: boolean; files: string[] };
			assert.equal(parsed.ok, true);
			assert.ok(Array.isArray(parsed.files) && parsed.files.includes('package.json'));

			// --verbose prints generated file paths and quotes spaces in cd next-step.
			const spacedDir = join(tmp, 'my spaced app');
			const verboseRes = await runCmd(kelvac, ['--verbose', 'new', spacedDir, '--layer', 'layer0', '--yes']);
			assert.equal(verboseRes.code, 0, `kelvac --verbose new failed:\n${verboseRes.stderr}\n${verboseRes.stdout}`);
			assert.ok(verboseRes.stdout.includes('package.json'), 'expected file list in --verbose output');
			assert.ok(verboseRes.stdout.includes(`cd "${spacedDir}"`), `expected quoted cd step in output:\n${verboseRes.stdout}`);

			// --quiet suppresses output and --git initializes .git.
			const quietGitDir = join(tmp, 'quiet-git-app');
			const quietRes = await runCmd(kelvac, ['--quiet', 'new', quietGitDir, '--layer', 'layer0', '--git', '--yes']);
			assert.equal(quietRes.code, 0, `kelvac --quiet new --git failed:\n${quietRes.stderr}\n${quietRes.stdout}`);
			assert.equal(quietRes.stdout.trim(), '');
			assert.ok(existsSync(join(quietGitDir, '.git')), 'expected .git directory when --git is passed');
		} finally {
			await rm(tmp, { recursive: true, force: true });
		}
	});
});
