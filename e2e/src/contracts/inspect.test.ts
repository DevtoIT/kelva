import type { Server } from 'node:http';

import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';

import { getFreePort } from '../shared/env.ts';
import { runInspectRaw } from '../shared/inspect.ts';

async function startFixtureHttpServer(): Promise<{ url: string; getLastTyped: () => string; close: () => Promise<void> }> {
	const port = await getFreePort();
	let lastTyped = '';

	const html = `<!doctype html>
<html lang="en">
<head>
	<meta charset="utf-8" />
	<title>Inspect Budget Fixture</title>
</head>
<body>
	<h1>Inspect CI Budgets</h1>
	<div class="form-box">
		<input type="text" value="" />
		<button type="button" onclick="
			const val = document.querySelector('.form-box input').value;
			const out = document.getElementById('typed-output');
			out.textContent = val;
			fetch('/recorded?val=' + encodeURIComponent(val)).then(() => {
				out.setAttribute('data-typed', val);
			});
		">Apply</button>
	</div>
	<p id="typed-output"></p>
</body>
</html>`;

	const server: Server = createServer((req, res) => {
		const reqUrl = new URL(req.url ?? '/', `http://127.0.0.1:${port}`);
		if (reqUrl.pathname === '/recorded') {
			lastTyped = reqUrl.searchParams.get('val') ?? '';
			res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
			res.end('ok');
			return;
		}
		if (reqUrl.pathname === '/favicon.ico') {
			res.writeHead(204);
			res.end();
			return;
		}
		res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
		res.end(html);
	});

	await new Promise<void>((resolveListen, reject) => {
		server.once('error', reject);
		server.listen(port, '127.0.0.1', () => resolveListen());
	});

	return {
		url: `http://127.0.0.1:${port}`,
		getLastTyped: () => lastTyped,
		close: () =>
			new Promise<void>((resolveClose) => {
				server.closeAllConnections();
				server.close(() => resolveClose());
			}),
	};
}

describe('kelvac inspect --check, --budget, [inspect.budgets], and quoted --do contracts', () => {
	it('exits 0 when within budget and executes quoted --do selectors and values', async () => {
		const server = await startFixtureHttpServer();
		try {
			const res = await runInspectRaw(server.url, {
				network: 'fast',
				check: true,
				budgets: ['pre_fcp_external_js=0', 'console_errors=0', 'csp_violations=0', 'max_wire_bytes=500000'],
				steps: ['wait load', 'type ".form-box input" "hello quoted world"', "click '.form-box button'", 'wait selector \'#typed-output[data-typed="hello quoted world"]\''],
			});

			assert.equal(res.code, 0, `expected exit code 0 when budgets pass, got ${String(res.code)}:\n${res.stderr}`);
			assert.equal(res.record.budget_violations?.length ?? 0, 0, `expected 0 budget violations, got: ${JSON.stringify(res.record.budget_violations)}`);
			assert.equal(server.getLastTyped(), 'hello quoted world');
			assert.ok(
				res.record.phases.steps.some((s) => s.step.includes('hello quoted world')),
				`expected quoted --do step in FlightRecord.phases.steps, got: ${JSON.stringify(res.record.phases.steps.map((s) => s.step))}`,
			);
		} finally {
			await server.close();
		}
	});

	it('exits with code 2 and emits budget_violations JSON when CLI --budget or [inspect.budgets] is violated', async () => {
		const server = await startFixtureHttpServer();
		const dir = await mkdtemp(join(tmpdir(), 'kelva-inspect-budget-'));
		try {
			// 1. CLI --budget violation (--budget implies --check)
			const cliViolation = await runInspectRaw(server.url, { network: 'fast', budgets: ['max_wire_bytes=10', 'console_errors=0'], steps: ['wait load'] });
			assert.equal(cliViolation.code, 2, `expected exit code 2 on CLI budget violation, got ${String(cliViolation.code)}:\n${cliViolation.stderr}`);
			const violations = cliViolation.record.budget_violations ?? [];
			assert.ok(violations.length >= 1, 'expected non-empty budget_violations array');
			const wireViolation = violations.find((v) => v.metric === 'max_wire_bytes');
			assert.ok(wireViolation, `expected max_wire_bytes violation, got: ${JSON.stringify(violations)}`);
			assert.equal(wireViolation.limit, 10);
			assert.ok(wireViolation.actual > 10, `expected actual wire bytes > 10, got ${wireViolation.actual}`);

			// 2. kelva.toml [inspect.budgets] violation
			await mkdir(join(dir, 'web/src/routes'), { recursive: true });
			await writeFile(join(dir, 'web/src/routes/index.tsx'), 'export default function Home() {\n\treturn <main><h1>Budget</h1></main>;\n}\n', 'utf8');
			const configPath = join(dir, 'kelva.toml');
			await writeFile(configPath, `[build]\nentry = "web/src/routes"\n\n[inspect.budgets]\nmax_wire_bytes = 5\npre_fcp_external_js = 0\n`, 'utf8');

			const configViolation = await runInspectRaw(server.url, { configPath, cwd: dir, network: 'fast', check: true, steps: ['wait load'] });
			assert.equal(configViolation.code, 2, `expected exit code 2 on [inspect.budgets] violation, got ${String(configViolation.code)}`);
			assert.ok(
				(configViolation.record.budget_violations ?? []).some((v) => v.metric === 'max_wire_bytes' && v.limit === 5),
				`expected [inspect.budgets] max_wire_bytes=5 violation, got: ${JSON.stringify(configViolation.record.budget_violations)}`,
			);
		} finally {
			await server.close();
			await rm(dir, { recursive: true, force: true });
		}
	});
});
