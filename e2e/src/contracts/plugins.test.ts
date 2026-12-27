import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { describe, it } from 'node:test';

import { ECHO_PLUGIN_SCRIPT, resolveKelvacBin, runCmd } from '../shared/env.ts';

interface KelvacDiagnosticEntry {
	file: string;
	line: number;
	column: number;
	code: string;
	message: string;
	level: string;
}

interface KelvacJsonReport {
	ok: boolean;
	build_hash: number;
	components: number;
	routes: number;
	rpcs: number;
	written?: number;
	unchanged?: number;
	generated_files?: string[];
	diagnostics: KelvacDiagnosticEntry[];
	error?: string;
}

async function createMinimalProject(dir: string, kelvaToml: string): Promise<void> {
	await mkdir(join(dir, 'web/src/routes'), { recursive: true });
	await mkdir(join(dir, 'server/src'), { recursive: true });
	await writeFile(join(dir, 'kelva.toml'), kelvaToml, 'utf8');
	await writeFile(join(dir, 'server/src/actions.rs'), '// dummy action source for discover\n', 'utf8');
	await writeFile(join(dir, 'web/src/routes/index.tsx'), `export default function Home() {\n\treturn <main><h1>Echo Plugin Test</h1></main>;\n}\n`, 'utf8');
}

function tomlString(value: string): string {
	return JSON.stringify(value);
}

describe('External stdio plugin protocol v1 contracts', () => {
	it('runs discover, view (with view_abi forwarding), and transport via explicit cmd', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-cmd-'));
		try {
			const kelvaToml = `[build]
entry = "web/src/routes"
out_dir = "gen"

[view]
cmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]
actions = ["server/src/actions.rs"]
abi_tag = "custom-abi-42"

[transport]
cmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]
transport_flag = true
`;
			await createMinimalProject(dir, kelvaToml);

			const kelvac = resolveKelvacBin();
			const checkRes = await runCmd(kelvac, ['--json', 'check'], { cwd: dir });
			assert.equal(checkRes.code, 0, `kelvac check failed: ${checkRes.stderr}\n${checkRes.stdout}`);
			const checkReport = JSON.parse(checkRes.stdout) as KelvacJsonReport;
			assert.equal(checkReport.ok, true);
			assert.equal(checkReport.routes, 1);
			assert.ok(checkReport.build_hash !== 0);

			const buildRes = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
			assert.equal(buildRes.code, 0, `kelvac build failed: ${buildRes.stderr}\n${buildRes.stdout}`);
			const buildReport = JSON.parse(buildRes.stdout) as KelvacJsonReport;
			assert.equal(buildReport.ok, true);
			assert.ok((buildReport.written ?? 0) >= 4);

			const discoverOut = JSON.parse(await readFile(join(dir, 'gen/echo-discover.json'), 'utf8')) as { kind: string; protocol_version: number; source_files: string[] };
			assert.equal(discoverOut.kind, 'discover');
			assert.equal(discoverOut.protocol_version, 1);
			assert.equal(discoverOut.source_files.length, 1);

			const viewOut = JSON.parse(await readFile(join(dir, 'gen/echo-view.json'), 'utf8')) as { kind: string; protocol_version: number; route_count: number };
			assert.equal(viewOut.kind, 'view');
			assert.equal(viewOut.protocol_version, 1);
			assert.equal(viewOut.route_count, 1);

			const transportOut = JSON.parse(await readFile(join(dir, 'gen/echo-transport.json'), 'utf8')) as {
				kind: string;
				protocol_version: number;
				view_abi: { plugin: string; tag: string; route_count: number } | null;
				options: { transport_flag?: boolean };
			};
			assert.equal(transportOut.kind, 'transport');
			assert.equal(transportOut.protocol_version, 1);
			assert.deepEqual(transportOut.view_abi, { plugin: 'echo-view', tag: 'custom-abi-42', route_count: 1 });
			assert.equal(transportOut.options.transport_flag, true);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it('discovers kelvac-view-* and kelvac-transport-* binaries on PATH', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-path-'));
		const binDir = join(dir, 'bin');
		try {
			await mkdir(binDir, { recursive: true });
			if (process.platform === 'win32') {
				const viewBin = join(binDir, 'kelvac-view-echo.cmd');
				const transportBin = join(binDir, 'kelvac-transport-echo.cmd');
				await writeFile(viewBin, `@echo off\r\nset ECHO_PLUGIN_EXPECTED_KIND=view\r\n"${process.execPath}" "${ECHO_PLUGIN_SCRIPT}" %*\r\n`, 'utf8');
				await writeFile(transportBin, `@echo off\r\nset ECHO_PLUGIN_EXPECTED_KIND=transport\r\n"${process.execPath}" "${ECHO_PLUGIN_SCRIPT}" %*\r\n`, 'utf8');
			} else {
				const viewBin = join(binDir, 'kelvac-view-echo');
				const transportBin = join(binDir, 'kelvac-transport-echo');
				await writeFile(viewBin, `#!/bin/sh\nECHO_PLUGIN_EXPECTED_KIND=view exec ${JSON.stringify(process.execPath)} ${JSON.stringify(ECHO_PLUGIN_SCRIPT)} "$@"\n`, 'utf8');
				await writeFile(
					transportBin,
					`#!/bin/sh\nECHO_PLUGIN_EXPECTED_KIND=transport exec ${JSON.stringify(process.execPath)} ${JSON.stringify(ECHO_PLUGIN_SCRIPT)} "$@"\n`,
					'utf8',
				);
				await chmod(viewBin, 0o755);
				await chmod(transportBin, 0o755);
			}

			const kelvaToml = `[build]
entry = "web/src/routes"
out_dir = "gen"

[view]
plugin = "echo"
actions = ["server/src/actions.rs"]
abi_tag = "path-discovered"

[transport]
plugin = "echo"
`;
			await createMinimalProject(dir, kelvaToml);

			const kelvac = resolveKelvacBin();
			const env = { ...process.env, PATH: `${binDir}${delimiter}${process.env.PATH ?? ''}` };
			const buildRes = await runCmd(kelvac, ['--json', 'build'], { cwd: dir, env });
			assert.equal(buildRes.code, 0, `kelvac build via PATH failed: ${buildRes.stderr}\n${buildRes.stdout}`);
			const report = JSON.parse(buildRes.stdout) as KelvacJsonReport;
			assert.equal(report.ok, true);

			const transportOut = JSON.parse(await readFile(join(dir, 'gen/echo-transport.json'), 'utf8')) as { view_abi: { tag: string } | null };
			assert.equal(transportOut.view_abi?.tag, 'path-discovered');
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it('rejects unsafe output paths returned by external plugins', async () => {
		const badPaths = ['../escape.txt', '/tmp/abs.txt', 'nested\\win.txt', 'bad\u0000name.txt', './dot.txt', 'a//b.txt', 'dir/'];
		const kelvac = resolveKelvacBin();

		for (const badPath of badPaths) {
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-badpath-'));
			try {
				const kelvaToml = `[build]
entry = "web/src/routes"
out_dir = "gen"

[view]
cmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]
mode = "unsafe_path"
bad_path = ${tomlString(badPath)}
`;
				await createMinimalProject(dir, kelvaToml);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.notEqual(res.code, 0, `expected kelvac build to reject path ${JSON.stringify(badPath)}`);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, false);
				assert.match(report.error ?? '', /invalid output path/i, `unexpected error for ${JSON.stringify(badPath)}: ${report.error}`);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}
	});

	it('fails on plugin error diagnostics, non-zero exit, and invalid JSON, but allows warnings', async () => {
		const kelvac = resolveKelvacBin();

		// 1. Warning diagnostic succeeds and preserves warning diagnostics in check + build --json
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-warn-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nactions = ["server/src/actions.rs"]\nmode = "diagnostic_warning"\nwarning_message = "custom-plugin-warn-msg"\n`,
				);
				const checkRes = await runCmd(kelvac, ['--json', 'check'], { cwd: dir });
				assert.equal(checkRes.code, 0, `warning check failed: ${checkRes.stderr}\n${checkRes.stdout}`);
				const checkReport = JSON.parse(checkRes.stdout) as KelvacJsonReport;
				assert.equal(checkReport.ok, true);
				assert.ok(
					checkReport.diagnostics.some((d) => d.level.toLowerCase() === 'warning' && d.message.includes('custom-plugin-warn-msg')),
					`expected plugin warning in checkReport.diagnostics, got: ${JSON.stringify(checkReport.diagnostics)}`,
				);

				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.equal(res.code, 0, `warning build failed: ${res.stderr}\n${res.stdout}`);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, true);
				assert.ok(
					report.diagnostics.some((d) => d.level.toLowerCase() === 'warning' && d.message.includes('custom-plugin-warn-msg')),
					`expected plugin warning in buildReport.diagnostics, got: ${JSON.stringify(report.diagnostics)}`,
				);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}

		// 2. Error diagnostic fails and preserves error diagnostics in check + build --json
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-err-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nactions = ["server/src/actions.rs"]\nmode = "diagnostic_error"\ndiagnostic_kind = "discover"\nerror_message = "discover-plugin-err-msg"\n`,
				);
				const checkRes = await runCmd(kelvac, ['--json', 'check'], { cwd: dir });
				assert.notEqual(checkRes.code, 0);
				const checkReport = JSON.parse(checkRes.stdout) as KelvacJsonReport;
				assert.equal(checkReport.ok, false);
				assert.ok(
					checkReport.diagnostics.some((d) => d.level.toLowerCase() === 'error' && d.message.includes('discover-plugin-err-msg')),
					`expected discover error in checkReport.diagnostics, got: ${JSON.stringify(checkReport.diagnostics)}`,
				);

				await writeFile(
					join(dir, 'kelva.toml'),
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nmode = "diagnostic_error"\ndiagnostic_kind = "view"\nerror_message = "view-plugin-err-msg"\n`,
					'utf8',
				);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.notEqual(res.code, 0);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, false);
				assert.match(report.error ?? '', /reported errors/i);
				assert.ok(
					report.diagnostics.some((d) => d.level.toLowerCase() === 'error' && d.message.includes('view-plugin-err-msg')),
					`expected view error in buildReport.diagnostics, got: ${JSON.stringify(report.diagnostics)}`,
				);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}

		// 3. Non-zero plugin exit fails
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-exit-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nmode = "exit_nonzero"\n`,
				);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.notEqual(res.code, 0);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, false);
				assert.match(report.error ?? '', /exited with status/i);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}

		// 4. Malformed JSON stdout fails
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-json-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nmode = "invalid_json"\n`,
				);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.notEqual(res.code, 0);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, false);
				assert.match(report.error ?? '', /json/i);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}
	});

	it('fails kelvac check on invalid TSX without creating out_dir', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'kelva-check-invalid-'));
		try {
			await createMinimalProject(dir, `[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\n`);
			await writeFile(join(dir, 'web/src/routes/index.tsx'), 'export default function Broken( { return <main><h1>Unclosed;\n', 'utf8');

			const kelvac = resolveKelvacBin();
			const res = await runCmd(kelvac, ['--json', 'check'], { cwd: dir });
			assert.notEqual(res.code, 0, 'expected kelvac check to fail on invalid TSX');
			const report = JSON.parse(res.stdout) as KelvacJsonReport;
			assert.equal(report.ok, false);
			assert.equal(existsSync(join(dir, 'gen')), false, 'expected kelvac check not to create out_dir');
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it('recursively scans [view].actions directories in sorted order while skipping dotfiles, target/, and duplicates', async () => {
		const dir = await mkdtemp(join(tmpdir(), 'kelva-actions-dir-'));
		try {
			await mkdir(join(dir, 'web/src/routes'), { recursive: true });
			await mkdir(join(dir, 'server/src/nested'), { recursive: true });
			await mkdir(join(dir, 'server/src/.hidden'), { recursive: true });
			await mkdir(join(dir, 'server/src/target'), { recursive: true });

			await writeFile(join(dir, 'web/src/routes/index.tsx'), 'export default function Home() {\n\treturn <main><h1>Actions Dir</h1></main>;\n}\n', 'utf8');
			await writeFile(join(dir, 'server/src/zeta.rs'), '#[kelva::action]\npub fn ping_zeta(count: u32) {}\n', 'utf8');
			await writeFile(join(dir, 'server/src/alpha.rs'), '#[kelva::action]\npub fn greet_alpha(name: String) -> String {\n\tname\n}\n', 'utf8');
			await writeFile(join(dir, 'server/src/nested/beta.rs'), '#[kelva::action]\npub fn check_beta() -> Result<()> {\n\tOk(())\n}\n', 'utf8');
			await writeFile(join(dir, 'server/src/.secret.rs'), '#[kelva::action]\npub fn ignored_dotfile() {}\n', 'utf8');
			await writeFile(join(dir, 'server/src/.hidden/skip.rs'), '#[kelva::action]\npub fn ignored_dotdir() {}\n', 'utf8');
			await writeFile(join(dir, 'server/src/target/skip.rs'), '#[kelva::action]\npub fn ignored_target() {}\n', 'utf8');
			await writeFile(join(dir, 'server/src/notes.txt'), 'not a rust file\n', 'utf8');

			const kelvac = resolveKelvacBin();

			// 1. Verify sorted, filtered, deduplicated source_files passed to discover
			await writeFile(
				join(dir, 'kelva.toml'),
				`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nactions = ["server/src", "server/src/alpha.rs"]\n`,
				'utf8',
			);
			const echoBuild = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
			assert.equal(echoBuild.code, 0, `echo dir scan failed: ${echoBuild.stderr}\n${echoBuild.stdout}`);
			const discoverOut = JSON.parse(await readFile(join(dir, 'gen/echo-discover.json'), 'utf8')) as { source_files: Array<string | { path?: string }> };
			const discoveredPaths = discoverOut.source_files.map((entry) => (typeof entry === 'string' ? entry : String(entry.path ?? ''))).map((p) => p.replaceAll('\\', '/'));
			assert.equal(discoveredPaths.length, 3, `expected 3 deduplicated .rs files, got: ${JSON.stringify(discoveredPaths)}`);
			assert.ok(discoveredPaths[0]?.endsWith('server/src/alpha.rs'), `expected alpha.rs first, got ${discoveredPaths[0]}`);
			assert.ok(discoveredPaths[1]?.endsWith('server/src/nested/beta.rs'), `expected nested/beta.rs second, got ${discoveredPaths[1]}`);
			assert.ok(discoveredPaths[2]?.endsWith('server/src/zeta.rs'), `expected zeta.rs third, got ${discoveredPaths[2]}`);

			// 2. Verify built-in rs view plugin discovers all 3 actions and emits rpc.gen.ts metadata
			await writeFile(
				join(dir, 'kelva.toml'),
				`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\nplugin = "rs"\nactions = ["server/src"]\nactions_client_out = "web/src/rpc.gen.ts"\n\n[transport]\nplugin = "rs-hyper"\n`,
				'utf8',
			);
			const rsCheck = await runCmd(kelvac, ['--json', 'check'], { cwd: dir });
			assert.equal(rsCheck.code, 0, `rs check failed: ${rsCheck.stderr}\n${rsCheck.stdout}`);
			const rsCheckReport = JSON.parse(rsCheck.stdout) as KelvacJsonReport;
			assert.equal(rsCheckReport.rpcs, 3);

			const rsBuild = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
			assert.equal(rsBuild.code, 0, `rs build failed: ${rsBuild.stderr}\n${rsBuild.stdout}`);
			const rpcGen = await readFile(join(dir, 'web/src/rpc.gen.ts'), 'utf8');
			assert.match(rpcGen, /export async function greetAlpha\(/);
			assert.match(rpcGen, /export async function checkBeta\(\): Promise<void>/);
			assert.match(rpcGen, /export async function pingZeta\(count: f64\): Promise<void>/);
			assert.match(rpcGen, /greetAlpha\.formPath = '\/_kv\/rpc\?id=[0-9a-f]{8}'/);
			assert.match(rpcGen, /pingZeta\.decodeFormData = /);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});
});
