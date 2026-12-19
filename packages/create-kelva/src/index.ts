#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

const PLATFORM_PACKAGES: Record<string, string> = {
	'darwin-arm64': '@kelva/kelvac-darwin-arm64/bin/kelvac',
	'darwin-x64': '@kelva/kelvac-darwin-x64/bin/kelvac',
	'linux-arm64-gnu': '@kelva/kelvac-linux-arm64-gnu/bin/kelvac',
	'linux-arm64-musl': '@kelva/kelvac-linux-arm64-musl/bin/kelvac',
	'linux-x64-gnu': '@kelva/kelvac-linux-x64-gnu/bin/kelvac',
	'linux-x64-musl': '@kelva/kelvac-linux-x64-musl/bin/kelvac',
	'win32-arm64': '@kelva/kelvac-win32-arm64-msvc/bin/kelvac.exe',
	'win32-x64': '@kelva/kelvac-win32-x64-msvc/bin/kelvac.exe',
};

function isMuslLinux(): boolean {
	if (process.platform !== 'linux') {
		return false;
	}
	try {
		const report = process.report?.getReport?.();
		const header = typeof report === 'object' && report !== null && 'header' in report ? report.header : null;
		const glibcVersionRuntime = typeof header === 'object' && header !== null && 'glibcVersionRuntime' in header ? header.glibcVersionRuntime : null;
		return !glibcVersionRuntime;
	} catch {
		return false;
	}
}

function resolveBinary(): string {
	if (process.env.KELVAC_BIN) {
		return process.env.KELVAC_BIN;
	}

	const key = process.platform === 'linux' ? `${process.platform}-${process.arch}-${isMuslLinux() ? 'musl' : 'gnu'}` : `${process.platform}-${process.arch}`;
	const pkgBin = PLATFORM_PACKAGES[key];
	if (pkgBin) {
		try {
			const require = createRequire(import.meta.url);
			return require.resolve(pkgBin);
		} catch {
			// Fall back to kelvac on PATH.
		}
	}

	return process.platform === 'win32' ? 'kelvac.exe' : 'kelvac';
}

const args = process.argv.slice(2);
const forwardArgs = args.length === 1 && (args[0] === '--version' || args[0] === '-V') ? args : ['new', ...args];
const bin = resolveBinary();
const result = spawnSync(bin, forwardArgs, { stdio: 'inherit' });

if (result.error) {
	if ('code' in result.error && result.error.code === 'ENOENT') {
		process.stderr.write(
			`Error: could not locate the kelvac binary at "${bin}" for ${process.platform}-${process.arch}.\nInstall kelvac on your PATH or set KELVAC_BIN to the kelvac executable path.\n`,
		);
	} else {
		process.stderr.write(`Error: failed to launch ${bin}: ${result.error.message}\n`);
	}
	process.exit(1);
}

if (result.signal) {
	process.kill(process.pid, result.signal);
}

process.exit(result.status ?? 1);
