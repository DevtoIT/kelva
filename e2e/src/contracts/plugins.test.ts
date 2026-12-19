import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { describe, it } from 'node:test';

import { ECHO_PLUGIN_SCRIPT, resolveKelvacBin, runCmd } from '../shared/env.ts';

interface KelvacJsonReport {
	ok: boolean;
	build_hash: number;
	components: number;
	routes: number;
	rpcs: number;
	written?: number;
	unchanged?: number;
	generated_files?: string[];
	diagnostics: unknown[];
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

		// 1. Warning diagnostic succeeds
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-warn-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nmode = "diagnostic_warning"\n`,
				);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.equal(res.code, 0, `warning build failed: ${res.stderr}\n${res.stdout}`);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, true);
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		}

		// 2. Error diagnostic fails
		{
			const dir = await mkdtemp(join(tmpdir(), 'kelva-plugin-err-'));
			try {
				await createMinimalProject(
					dir,
					`[build]\nentry = "web/src/routes"\nout_dir = "gen"\n\n[view]\ncmd = [${tomlString(process.execPath)}, ${tomlString(ECHO_PLUGIN_SCRIPT)}]\nmode = "diagnostic_error"\n`,
				);
				const res = await runCmd(kelvac, ['--json', 'build'], { cwd: dir });
				assert.notEqual(res.code, 0);
				const report = JSON.parse(res.stdout) as KelvacJsonReport;
				assert.equal(report.ok, false);
				assert.match(report.error ?? '', /reported errors/i);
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
});
