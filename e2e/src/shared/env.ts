import type { ChildProcess } from 'node:child_process';
import type { Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import type { Browser, Page } from 'playwright-core';

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { readFile, stat } from 'node:fs/promises';
import { createServer as createHttpServer } from 'node:http';
import { createServer as createNetServer } from 'node:net';
import { extname, isAbsolute, join, relative, resolve } from 'node:path';
import { chromium } from 'playwright-core';

export const E2E_ROOT = resolve(import.meta.dirname, '../..');
export const REPO_ROOT = resolve(E2E_ROOT, '..');
export const CARGO_TARGET_DIR = join(REPO_ROOT, 'target');
export const ECHO_PLUGIN_SCRIPT = join(E2E_ROOT, 'plugins/echo-plugin/echo-plugin.ts');

const CHROME_CANDIDATES = [
	'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
	'/Applications/Chromium.app/Contents/MacOS/Chromium',
	'/Applications/Brave Browser.app/Contents/MacOS/Brave Browser',
	'/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
	'/usr/bin/google-chrome',
	'/usr/bin/google-chrome-stable',
	'/usr/bin/chromium',
	'/usr/bin/chromium-browser',
];

const MIME_TYPES: Record<string, string> = {
	'.html': 'text/html; charset=utf-8',
	'.js': 'text/javascript; charset=utf-8',
	'.mjs': 'text/javascript; charset=utf-8',
	'.css': 'text/css; charset=utf-8',
	'.json': 'application/json; charset=utf-8',
	'.svg': 'image/svg+xml',
	'.png': 'image/png',
	'.ico': 'image/x-icon',
	'.wasm': 'application/wasm',
};

export function exeName(base: string): string {
	return process.platform === 'win32' ? `${base}.exe` : base;
}

export function resolveKelvacBin(): string {
	if (process.env.KELVAC_BIN) {
		return process.env.KELVAC_BIN;
	}
	const binName = exeName('kelvac');
	const debugBin = join(REPO_ROOT, 'target/debug', binName);
	if (existsSync(debugBin)) {
		return debugBin;
	}
	const releaseBin = join(REPO_ROOT, 'target/release', binName);
	if (existsSync(releaseBin)) {
		return releaseBin;
	}
	throw new Error(`kelvac binary not found at ${debugBin} or ${releaseBin}. Run \`cargo build --bin kelvac\` first.`);
}

export function resolveChromeBin(): string | undefined {
	if (process.env.KELVA_CHROME && existsSync(process.env.KELVA_CHROME)) {
		return process.env.KELVA_CHROME;
	}
	for (const candidate of CHROME_CANDIDATES) {
		if (existsSync(candidate)) {
			return candidate;
		}
	}
	return undefined;
}

export async function launchBrowser(): Promise<Browser> {
	const executablePath = resolveChromeBin();
	return chromium.launch({ executablePath, headless: true, args: ['--no-sandbox', '--disable-dev-shm-usage'] });
}

export function attachPageErrorCollector(page: Page, opts: { ignoreConsoleErrors?: boolean } = {}): string[] {
	const errors: string[] = [];
	page.on('pageerror', (err) => errors.push(err.message));
	if (!opts.ignoreConsoleErrors) {
		page.on('console', (msg) => {
			if (msg.type() === 'error' && !msg.text().includes('favicon.ico') && !msg.location().url.endsWith('/favicon.ico')) {
				errors.push(`${msg.text()} (${msg.location().url})`);
			}
		});
	}
	return errors;
}

export async function getFreePort(): Promise<number> {
	return new Promise((resolvePort, reject) => {
		const server = createNetServer();
		server.unref();
		server.on('error', reject);
		server.listen(0, '127.0.0.1', () => {
			const address = server.address() as AddressInfo | null;
			const port = address?.port;
			server.close((err) => {
				if (err) {
					reject(err);
				} else if (typeof port === 'number') {
					resolvePort(port);
				} else {
					reject(new Error('Failed to allocate ephemeral TCP port'));
				}
			});
		});
	});
}

export interface CmdResult {
	code: number | null;
	signal: NodeJS.Signals | null;
	stdout: string;
	stderr: string;
}

export interface RunCmdOptions {
	cwd?: string;
	env?: NodeJS.ProcessEnv;
	stdin?: string;
	timeoutMs?: number;
}

export function runCmd(bin: string, args: string[], opts: RunCmdOptions = {}): Promise<CmdResult> {
	return new Promise((resolveResult, reject) => {
		const detached = process.platform !== 'win32';
		const child = spawn(bin, args, { cwd: opts.cwd, env: opts.env ?? process.env, detached, stdio: ['pipe', 'pipe', 'pipe'] });

		const stdoutChunks: Buffer[] = [];
		const stderrChunks: Buffer[] = [];
		child.stdout.on('data', (chunk: Buffer) => stdoutChunks.push(chunk));
		child.stderr.on('data', (chunk: Buffer) => stderrChunks.push(chunk));

		let timer: NodeJS.Timeout | undefined;
		if (opts.timeoutMs) {
			timer = setTimeout(() => {
				if (detached && child.pid !== undefined) {
					try {
						process.kill(-child.pid, 'SIGKILL');
					} catch {
						child.kill('SIGKILL');
					}
				} else {
					child.kill('SIGKILL');
				}
				reject(new Error(`Command timed out after ${opts.timeoutMs}ms: ${bin} ${args.join(' ')}`));
			}, opts.timeoutMs);
		}

		child.on('error', (err) => {
			if (timer) clearTimeout(timer);
			reject(err);
		});

		child.on('close', (code, signal) => {
			if (timer) clearTimeout(timer);
			resolveResult({ code, signal, stdout: Buffer.concat(stdoutChunks).toString('utf8'), stderr: Buffer.concat(stderrChunks).toString('utf8') });
		});

		if (opts.stdin !== undefined) {
			child.stdin.write(opts.stdin);
		}
		child.stdin.end();
	});
}

export interface ManagedProcess {
	child: ChildProcess;
	logs: () => string;
	stop: () => Promise<void>;
}

export function spawnManaged(bin: string, args: string[], opts: { cwd?: string; env?: NodeJS.ProcessEnv } = {}): ManagedProcess {
	const detached = process.platform !== 'win32';
	const child = spawn(bin, args, { cwd: opts.cwd, env: opts.env ?? process.env, detached, stdio: ['ignore', 'pipe', 'pipe'] });

	const logChunks: string[] = [];
	child.stdout?.on('data', (chunk: Buffer) => logChunks.push(chunk.toString('utf8')));
	child.stderr?.on('data', (chunk: Buffer) => logChunks.push(chunk.toString('utf8')));

	const exitPromise = new Promise<void>((resolveExit) => {
		child.once('close', () => resolveExit());
		child.once('error', () => resolveExit());
	});

	const signalTree = (signal: NodeJS.Signals): void => {
		if (detached && child.pid !== undefined) {
			try {
				process.kill(-child.pid, signal);
				return;
			} catch {
				// Fall back to signaling the direct child.
			}
		}
		child.kill(signal);
	};

	return {
		child,
		logs: () => logChunks.join(''),
		stop: async () => {
			if (child.exitCode !== null || child.killed) {
				await exitPromise;
				return;
			}
			signalTree('SIGTERM');
			const killTimer = setTimeout(() => {
				if (child.exitCode === null) {
					signalTree('SIGKILL');
				}
			}, 3000);
			await exitPromise;
			clearTimeout(killTimer);
		},
	};
}

export async function waitForHttp(url: string, opts: { timeoutMs?: number; expectStatus?: number; logs?: () => string } = {}): Promise<Response> {
	const timeoutMs = opts.timeoutMs ?? 20_000;
	const deadline = Date.now() + timeoutMs;
	let lastError = 'no response';

	while (Date.now() < deadline) {
		try {
			const res = await fetch(url);
			if (opts.expectStatus !== undefined ? res.status === opts.expectStatus : res.status < 500) {
				return res;
			}
			lastError = `HTTP ${res.status}`;
		} catch (err) {
			lastError = err instanceof Error ? err.message : String(err);
		}
		await new Promise((r) => setTimeout(r, 150));
	}

	const logTail = opts.logs ? `\nProcess logs:\n${opts.logs()}` : '';
	throw new Error(`Timed out waiting for ${url} (${lastError})${logTail}`);
}

export interface StaticServer {
	url: string;
	close: () => Promise<void>;
}

export async function serveStaticDir(rootDir: string, spaFallback = false): Promise<StaticServer> {
	const port = await getFreePort();
	const server: Server = createHttpServer(async (req, res) => {
		const reqUrl = new URL(req.url ?? '/', `http://127.0.0.1:${port}`);
		let pathname: string;
		try {
			pathname = decodeURIComponent(reqUrl.pathname);
		} catch {
			res.writeHead(400);
			res.end('Bad Request');
			return;
		}
		if (pathname.endsWith('/')) {
			pathname = `${pathname}index.html`;
		}

		const resolvedRoot = resolve(rootDir);
		let filePath = resolve(resolvedRoot, `.${pathname}`);
		const relPath = relative(resolvedRoot, filePath);
		if (relPath.startsWith('..') || isAbsolute(relPath)) {
			res.writeHead(403);
			res.end('Forbidden');
			return;
		}

		try {
			const info = await stat(filePath);
			if (info.isDirectory()) {
				filePath = join(filePath, 'index.html');
			}
			const content = await readFile(filePath);
			res.writeHead(200, { 'content-type': MIME_TYPES[extname(filePath)] ?? 'application/octet-stream' });
			res.end(content);
		} catch {
			if (spaFallback) {
				try {
					const indexContent = await readFile(join(rootDir, 'index.html'));
					res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
					res.end(indexContent);
					return;
				} catch {
					// Fall through to 404.
				}
			}
			res.writeHead(404);
			res.end('Not found');
		}
	});

	await new Promise<void>((resolveListen, reject) => {
		server.once('error', reject);
		server.listen(port, '127.0.0.1', () => resolveListen());
	});

	return { url: `http://127.0.0.1:${port}`, close: () => new Promise<void>((resolveClose) => server.close(() => resolveClose())) };
}
