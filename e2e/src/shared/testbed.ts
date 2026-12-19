import { join } from 'node:path';

import { CARGO_TARGET_DIR, E2E_ROOT, exeName, getFreePort, REPO_ROOT, resolveKelvacBin, runCmd, spawnManaged, waitForHttp } from './env.ts';

export { CARGO_TARGET_DIR };
export const TESTBED_DIR = join(E2E_ROOT, 'testbed');
export const TESTBED_WEB_DIR = join(TESTBED_DIR, 'web');
export const TESTBED_MPA_DIR = join(TESTBED_DIR, 'mpa');
export const TESTBED_SPA_DIR = join(TESTBED_DIR, 'spa');
export const TESTBED_SERVER_MANIFEST = join(TESTBED_DIR, 'server/Cargo.toml');

let builtDefaultTestbed = false;
let builtMpa = false;
let builtSpa = false;

export async function buildTestbed(): Promise<void> {
	if (builtDefaultTestbed || process.env.KELVA_TESTBED_PREBUILT === '1') {
		return;
	}

	const kelvac = resolveKelvacBin();
	const kelvacRes = await runCmd(kelvac, ['build'], { cwd: TESTBED_DIR, timeoutMs: 60_000 });
	if (kelvacRes.code !== 0) {
		throw new Error(`kelvac build in testbed failed:\n${kelvacRes.stderr}\n${kelvacRes.stdout}`);
	}

	const viteRes = await runCmd('pnpm', ['--dir', TESTBED_WEB_DIR, 'exec', 'vite', 'build'], { cwd: REPO_ROOT, timeoutMs: 60_000 });
	if (viteRes.code !== 0) {
		throw new Error(`vite build in testbed/web failed:\n${viteRes.stderr}\n${viteRes.stdout}`);
	}

	const cargoRes = await runCmd('cargo', ['build', '--manifest-path', TESTBED_SERVER_MANIFEST], {
		cwd: TESTBED_DIR,
		env: { ...process.env, CARGO_TARGET_DIR },
		timeoutMs: 180_000,
	});
	if (cargoRes.code !== 0) {
		throw new Error(`cargo build for testbed/server failed:\n${cargoRes.stderr}\n${cargoRes.stdout}`);
	}

	builtDefaultTestbed = true;
}

export async function buildTestbedMpa(): Promise<string> {
	if (!builtMpa) {
		const res = await runCmd('pnpm', ['--dir', TESTBED_MPA_DIR, 'exec', 'vite', 'build'], { cwd: REPO_ROOT, timeoutMs: 60_000 });
		if (res.code !== 0) {
			throw new Error(`vite build in testbed/mpa failed:\n${res.stderr}\n${res.stdout}`);
		}
		builtMpa = true;
	}
	return join(TESTBED_MPA_DIR, 'dist');
}

export async function buildTestbedSpa(): Promise<string> {
	if (!builtSpa) {
		const res = await runCmd('pnpm', ['--dir', TESTBED_SPA_DIR, 'exec', 'vite', 'build'], { cwd: REPO_ROOT, timeoutMs: 60_000 });
		if (res.code !== 0) {
			throw new Error(`vite build in testbed/spa failed:\n${res.stderr}\n${res.stdout}`);
		}
		builtSpa = true;
	}
	return join(TESTBED_SPA_DIR, 'dist');
}

export interface RunningTestbed {
	url: string;
	port: number;
	logs: () => string;
	stop: () => Promise<void>;
	resetGates: (gate?: string) => Promise<void>;
	releaseGate: (gate: string) => Promise<void>;
	failGate: (gate: string) => Promise<void>;
}

export async function startTestbedServer(): Promise<RunningTestbed> {
	const port = await getFreePort();
	const binPath = join(CARGO_TARGET_DIR, 'debug', exeName('kelva-testbed'));

	const proc = spawnManaged(binPath, [], { cwd: TESTBED_DIR, env: { ...process.env, HOST: '127.0.0.1', PORT: String(port) } });

	const url = `http://127.0.0.1:${port}`;
	await waitForHttp(`${url}/pure-static`, { timeoutMs: 20_000, expectStatus: 200, logs: proc.logs });

	return {
		url,
		port,
		logs: proc.logs,
		stop: proc.stop,
		resetGates: async (gate?: string) => {
			const path = gate ? `/__ctl/reset/${encodeURIComponent(gate)}` : '/__ctl/reset';
			const res = await fetch(`${url}${path}`, { method: 'POST' });
			if (!res.ok) {
				throw new Error(`Failed to reset gates (${res.status})`);
			}
		},
		releaseGate: async (gate: string) => {
			const res = await fetch(`${url}/__ctl/release/${encodeURIComponent(gate)}`, { method: 'POST' });
			if (!res.ok) {
				throw new Error(`Failed to release gate ${gate} (${res.status})`);
			}
		},
		failGate: async (gate: string) => {
			const res = await fetch(`${url}/__ctl/fail/${encodeURIComponent(gate)}`, { method: 'POST' });
			if (!res.ok) {
				throw new Error(`Failed to fail gate ${gate} (${res.status})`);
			}
		},
	};
}
