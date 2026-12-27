#!/usr/bin/env node
import { basename } from 'node:path';

const PROTOCOL_VERSION = 1;

interface PluginDiagnostic {
	level: 'error' | 'warning';
	message: string;
	source_file: string;
}

interface PluginIr {
	routes?: unknown[];
	components?: unknown[];
}

interface PluginEnvelope {
	protocol_version?: unknown;
	kind?: unknown;
	project_root?: unknown;
	source_files?: unknown[];
	assets?: unknown;
	view_abi?: unknown;
	ir?: PluginIr;
	options?: Record<string, unknown>;
}

function readStdin(): Promise<string> {
	return new Promise((resolve, reject) => {
		const chunks: Buffer[] = [];
		process.stdin.on('data', (chunk: Buffer) => chunks.push(chunk));
		process.stdin.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
		process.stdin.on('error', reject);
	});
}

function inferExpectedKind(): string | null {
	if (process.env.ECHO_PLUGIN_EXPECTED_KIND) {
		return process.env.ECHO_PLUGIN_EXPECTED_KIND;
	}
	const exe = basename(process.argv[1] ?? '');
	if (exe.startsWith('kelvac-view-')) {
		return 'view';
	}
	if (exe.startsWith('kelvac-transport-')) {
		return 'transport';
	}
	return null;
}

function fail(message: string, code = 1): never {
	process.stderr.write(`${message}\n`);
	process.exit(code);
}

async function main(): Promise<void> {
	const raw = await readStdin();
	let parsed: unknown;
	try {
		parsed = JSON.parse(raw);
	} catch (err) {
		fail(`plugin JSON error: ${err instanceof Error ? err.message : String(err)}`);
	}
	if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
		fail('plugin JSON error: expected JSON object');
	}
	const envelope = parsed as PluginEnvelope;

	if (envelope.protocol_version !== PROTOCOL_VERSION) {
		fail(`unsupported plugin protocol version ${String(envelope.protocol_version)} (expected ${PROTOCOL_VERSION})`);
	}

	const expectedKind = inferExpectedKind();
	const kind = envelope.kind;
	if (expectedKind === 'view' && kind !== 'view' && kind !== 'discover') {
		fail(`plugin kind mismatch: expected view, got ${String(kind)}`);
	}
	if (expectedKind === 'transport' && kind !== 'transport') {
		fail(`plugin kind mismatch: expected transport, got ${String(kind)}`);
	}

	const options = envelope.options ?? {};
	const mode = process.env.ECHO_PLUGIN_MODE ?? (typeof options.mode === 'string' ? options.mode : 'ok');

	if (mode === 'exit_nonzero') {
		fail(String(options.error_message ?? 'echo plugin forced non-zero exit'), 2);
	}

	if (mode === 'invalid_json') {
		process.stdout.write('{not valid json');
		return;
	}

	if (mode === 'unsafe_path') {
		const badPath = String(options.bad_path ?? '../escape.txt');
		const payload = { files: [{ path: badPath, content: 'unsafe' }], diagnostics: [] };
		process.stdout.write(JSON.stringify(payload));
		return;
	}

	const targetKind = typeof options.diagnostic_kind === 'string' ? options.diagnostic_kind : null;
	const matchesDiagnosticKind = targetKind === null || targetKind === kind;

	if (mode === 'diagnostic_error' && matchesDiagnosticKind) {
		const errDiag: PluginDiagnostic = {
			level: 'error',
			message: String(options.error_message ?? 'echo plugin reported error'),
			source_file: typeof options.source_file === 'string' ? options.source_file : 'web/src/routes/index.tsx',
		};
		if (kind === 'discover') {
			process.stdout.write(
				JSON.stringify({ type_pool: [], structs: [], enums: [], tuples: [], unions: [], rpcs: [], handle_tags: {}, rpc_meta: {}, files: [], diagnostics: [errDiag] }),
			);
			return;
		}
		process.stdout.write(JSON.stringify({ files: [], diagnostics: [errDiag] }));
		return;
	}

	const diagnostics: PluginDiagnostic[] = [];
	if ((mode === 'diagnostic_warning' || options.emit_warning) && matchesDiagnosticKind) {
		diagnostics.push({
			level: 'warning',
			message: String(options.warning_message ?? 'echo plugin warning'),
			source_file: typeof options.source_file === 'string' ? options.source_file : 'web/src/routes/index.tsx',
		});
	}

	if (kind === 'discover') {
		const output = {
			type_pool: [],
			structs: [],
			enums: [],
			tuples: [],
			unions: [],
			rpcs: [],
			handle_tags: {},
			rpc_meta: {},
			files: [
				{
					path: 'echo-discover.json',
					content: JSON.stringify(
						{ kind, protocol_version: envelope.protocol_version, project_root: envelope.project_root, source_files: envelope.source_files ?? [], options },
						null,
						2,
					),
				},
			],
			diagnostics,
		};
		process.stdout.write(JSON.stringify(output));
		return;
	}

	if (kind === 'view') {
		const abiTag = typeof options.abi_tag === 'string' ? options.abi_tag : 'echo-abi-v1';
		const routeCount = Array.isArray(envelope.ir?.routes) ? envelope.ir.routes.length : 0;
		const componentCount = Array.isArray(envelope.ir?.components) ? envelope.ir.components.length : 0;
		const output = {
			files: [
				{
					path: 'echo-view.json',
					content: JSON.stringify(
						{
							kind,
							protocol_version: envelope.protocol_version,
							project_root: envelope.project_root,
							assets: envelope.assets,
							options,
							route_count: routeCount,
							component_count: componentCount,
						},
						null,
						2,
					),
				},
			],
			diagnostics,
			view_abi: { plugin: 'echo-view', tag: abiTag, route_count: routeCount },
		};
		process.stdout.write(JSON.stringify(output));
		return;
	}

	if (kind === 'transport') {
		const routeCount = Array.isArray(envelope.ir?.routes) ? envelope.ir.routes.length : 0;
		const output = {
			files: [
				{
					path: 'echo-transport.json',
					content: JSON.stringify(
						{
							kind,
							protocol_version: envelope.protocol_version,
							project_root: envelope.project_root,
							assets: envelope.assets,
							view_abi: envelope.view_abi ?? null,
							options,
							route_count: routeCount,
						},
						null,
						2,
					),
				},
			],
			diagnostics,
		};
		process.stdout.write(JSON.stringify(output));
		return;
	}

	fail(`unknown plugin kind: ${String(kind)}`);
}

main().catch((err: unknown) => {
	fail(err instanceof Error ? err.message : String(err));
});
