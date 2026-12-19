import type { ManifestEnumSchema, ManifestStructSchema } from '@kelva/core/kbp';

import * as fs from 'node:fs';
import * as path from 'node:path';

export const MANIFEST_PROTOCOL_VERSION = 1;
export const DEFAULT_CHUNK_PREFIX = 'virtual:kelva/chunk/';
export const VALID_IDENTIFIER_RE = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

export type ClientChunkKind = 'lazy_handler' | 'mount_hook' | 'effect_hook' | 'computed_fn' | 'structural_block';

export interface ClientRefBinding {
	readonly ref_name: string;
	readonly node_slot: number;
	readonly has_user_id: boolean;
	readonly user_id?: string | null;
}

export interface ManifestStoreBinding {
	readonly name: string;
	readonly fields: readonly (readonly [string, number])[];
}

export interface ManifestImport {
	readonly local: string;
	readonly imported: string;
	readonly source: string;
	readonly is_default: boolean;
	readonly is_namespace: boolean;
}

export interface ManifestModuleDecl {
	readonly span_start: number;
	readonly span_end: number;
	readonly code: string;
}

export interface ClientChunkEntry {
	readonly chunk_id: string;
	readonly symbol: string;
	readonly kind: ClientChunkKind;
	readonly source_file: string;
	readonly span_start: number;
	readonly span_end: number;
	readonly code: string;
	readonly captured_signals: readonly number[];
	readonly captured_locals: readonly string[];
	readonly ref_bindings?: readonly ClientRefBinding[];
	readonly signal_names?: readonly string[];
	readonly store_bindings?: readonly ManifestStoreBinding[];
	readonly imports?: readonly ManifestImport[];
	readonly module_decls?: readonly ManifestModuleDecl[];
	readonly uses_mount_scope: boolean;
	readonly uses_kbp_runtime?: boolean;
	readonly needs_complex_kbp?: boolean;
	readonly needs_schemas?: boolean;
	readonly is_async: boolean;
}

export interface ClientRouteEntry {
	readonly path: string;
	readonly component: string;
	readonly source_file: string;
	readonly layouts: readonly string[];
	readonly layout_files?: readonly string[];
	readonly component_files?: readonly string[];
	readonly mount_chunks?: readonly string[];
	readonly layout_chunks?: readonly string[];
	readonly page_chunks?: readonly string[];
	readonly stylesheets?: readonly string[];
	readonly not_found: boolean;
}

export interface ClientSplitManifest {
	readonly protocol_version: number;
	readonly build_hash: number;
	readonly chunk_base: string;
	readonly has_nav?: boolean;
	readonly stylesheet?: string | null;
	readonly stylesheets?: readonly string[];
	readonly structs?: readonly ManifestStructSchema[];
	readonly enums?: readonly ManifestEnumSchema[];
	readonly entries: readonly ClientChunkEntry[];
	readonly routes: readonly ClientRouteEntry[];
}

const VALID_CHUNK_KINDS = new Set<string>(['lazy_handler', 'mount_hook', 'effect_hook', 'computed_fn', 'structural_block']);

function parseModuleDecls(raw: unknown): ManifestModuleDecl[] | undefined {
	if (!Array.isArray(raw)) {
		return undefined;
	}
	const out: ManifestModuleDecl[] = [];
	for (const item of raw) {
		if (typeof item !== 'object' || item === null) {
			continue;
		}
		const rec = item as Record<string, unknown>;
		if (typeof rec.span_start === 'number' && typeof rec.span_end === 'number' && typeof rec.code === 'string') {
			out.push({ span_start: rec.span_start, span_end: rec.span_end, code: rec.code });
		}
	}
	return out;
}

function parseStoreBindings(raw: unknown): ManifestStoreBinding[] | undefined {
	if (!Array.isArray(raw)) {
		return undefined;
	}
	const out: ManifestStoreBinding[] = [];
	for (const item of raw) {
		if (typeof item !== 'object' || item === null) {
			continue;
		}
		const rec = item as Record<string, unknown>;
		if (typeof rec.name !== 'string' || !Array.isArray(rec.fields)) {
			continue;
		}
		const fields: Array<readonly [string, number]> = [];
		for (const pair of rec.fields) {
			if (Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'number') {
				fields.push([pair[0], pair[1]]);
			}
		}
		out.push({ name: rec.name, fields });
	}
	return out;
}

function parseManifestImports(raw: unknown): ManifestImport[] | undefined {
	if (!Array.isArray(raw)) {
		return undefined;
	}
	const out: ManifestImport[] = [];
	for (const item of raw) {
		if (typeof item !== 'object' || item === null) {
			continue;
		}
		const rec = item as Record<string, unknown>;
		if (typeof rec.local === 'string' && typeof rec.source === 'string') {
			out.push({
				local: rec.local,
				imported: typeof rec.imported === 'string' ? rec.imported : rec.local,
				source: rec.source,
				is_default: Boolean(rec.is_default),
				is_namespace: Boolean(rec.is_namespace),
			});
		}
	}
	return out;
}

export function validateManifest(raw: unknown, sourceLabel: string): ClientSplitManifest {
	if (typeof raw !== 'object' || raw === null) {
		throw new Error(`Invalid Kelva split manifest (${sourceLabel}): expected JSON object`);
	}
	const obj = raw as Record<string, unknown>;
	if (obj.protocol_version !== MANIFEST_PROTOCOL_VERSION) {
		throw new Error(`Unsupported Kelva split manifest protocol_version in ${sourceLabel}: expected ${MANIFEST_PROTOCOL_VERSION}, got ${String(obj.protocol_version)}`);
	}
	if (typeof obj.build_hash !== 'number' || !Number.isFinite(obj.build_hash)) {
		throw new Error(`Invalid Kelva split manifest (${sourceLabel}): build_hash must be a number`);
	}
	if (typeof obj.chunk_base !== 'string') {
		throw new Error(`Invalid Kelva split manifest (${sourceLabel}): chunk_base must be a string`);
	}

	const rawEntries = obj.entries ?? [];
	const rawRoutes = obj.routes ?? [];
	if (!Array.isArray(rawEntries)) {
		throw new Error(`Invalid Kelva split manifest (${sourceLabel}): entries must be an array`);
	}
	if (!Array.isArray(rawRoutes)) {
		throw new Error(`Invalid Kelva split manifest (${sourceLabel}): routes must be an array`);
	}

	const entries: ClientChunkEntry[] = [];
	for (const item of rawEntries) {
		if (typeof item !== 'object' || item === null) {
			throw new Error(`Invalid Kelva split manifest (${sourceLabel}): chunk entry must be an object`);
		}
		const rec = item as Record<string, unknown>;
		if (typeof rec.chunk_id !== 'string' || rec.chunk_id.length === 0) {
			throw new Error(`Invalid Kelva split manifest (${sourceLabel}): chunk_id must be a non-empty string`);
		}
		if (typeof rec.symbol !== 'string' || !VALID_IDENTIFIER_RE.test(rec.symbol)) {
			throw new Error(`Invalid Kelva split manifest (${sourceLabel}): symbol "${String(rec.symbol)}" is not a valid JS identifier`);
		}
		if (typeof rec.kind !== 'string' || !VALID_CHUNK_KINDS.has(rec.kind)) {
			throw new Error(`Invalid Kelva split manifest (${sourceLabel}): unknown chunk kind "${String(rec.kind)}"`);
		}
		if (typeof rec.code !== 'string') {
			throw new Error(`Invalid Kelva split manifest (${sourceLabel}): entry "${rec.symbol}" code must be a string`);
		}
		const refBindings: ClientRefBinding[] = [];
		if (Array.isArray(rec.ref_bindings)) {
			for (const rawRef of rec.ref_bindings) {
				if (typeof rawRef !== 'object' || rawRef === null) {
					continue;
				}
				const refRec = rawRef as Record<string, unknown>;
				if (typeof refRec.ref_name === 'string' && refRec.ref_name.length > 0 && typeof refRec.node_slot === 'number') {
					refBindings.push({
						ref_name: refRec.ref_name,
						node_slot: refRec.node_slot,
						has_user_id: Boolean(refRec.has_user_id),
						user_id: typeof refRec.user_id === 'string' ? refRec.user_id : null,
					});
				}
			}
		}
		entries.push({
			chunk_id: rec.chunk_id,
			symbol: rec.symbol,
			kind: rec.kind as ClientChunkKind,
			source_file: typeof rec.source_file === 'string' ? rec.source_file : '',
			span_start: typeof rec.span_start === 'number' ? rec.span_start : 0,
			span_end: typeof rec.span_end === 'number' ? rec.span_end : 0,
			code: rec.code,
			captured_signals: Array.isArray(rec.captured_signals) ? (rec.captured_signals as number[]) : [],
			captured_locals: Array.isArray(rec.captured_locals) ? (rec.captured_locals as string[]) : [],
			ref_bindings: refBindings,
			...(Array.isArray(rec.signal_names) ? { signal_names: rec.signal_names.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.store_bindings) ? { store_bindings: parseStoreBindings(rec.store_bindings) } : {}),
			...(Array.isArray(rec.imports) ? { imports: parseManifestImports(rec.imports) } : {}),
			...(Array.isArray(rec.module_decls) ? { module_decls: parseModuleDecls(rec.module_decls) } : {}),
			uses_mount_scope: Boolean(rec.uses_mount_scope),
			...(typeof rec.uses_kbp_runtime === 'boolean' ? { uses_kbp_runtime: rec.uses_kbp_runtime } : {}),
			...(typeof rec.needs_complex_kbp === 'boolean' ? { needs_complex_kbp: rec.needs_complex_kbp } : {}),
			...(typeof rec.needs_schemas === 'boolean' ? { needs_schemas: rec.needs_schemas } : {}),
			is_async: Boolean(rec.is_async),
		});
	}

	const routes: ClientRouteEntry[] = [];
	for (const item of rawRoutes) {
		if (typeof item !== 'object' || item === null) {
			continue;
		}
		const rec = item as Record<string, unknown>;
		routes.push({
			path: typeof rec.path === 'string' ? rec.path : '/',
			component: typeof rec.component === 'string' ? rec.component : '',
			source_file: typeof rec.source_file === 'string' ? rec.source_file : '',
			layouts: Array.isArray(rec.layouts) ? (rec.layouts as string[]) : [],
			...(Array.isArray(rec.layout_files) ? { layout_files: rec.layout_files.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.component_files) ? { component_files: rec.component_files.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.mount_chunks) ? { mount_chunks: rec.mount_chunks.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.layout_chunks) ? { layout_chunks: rec.layout_chunks.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.page_chunks) ? { page_chunks: rec.page_chunks.filter((s): s is string => typeof s === 'string') } : {}),
			...(Array.isArray(rec.stylesheets) ? { stylesheets: rec.stylesheets.filter((s): s is string => typeof s === 'string') } : {}),
			not_found: Boolean(rec.not_found),
		});
	}

	return {
		protocol_version: MANIFEST_PROTOCOL_VERSION,
		build_hash: obj.build_hash,
		chunk_base: obj.chunk_base,
		has_nav: typeof obj.has_nav === 'boolean' ? obj.has_nav : undefined,
		stylesheet: typeof obj.stylesheet === 'string' ? obj.stylesheet : null,
		...(Array.isArray(obj.stylesheets) ? { stylesheets: obj.stylesheets.filter((s): s is string => typeof s === 'string') } : {}),
		...(Array.isArray(obj.structs) ? { structs: obj.structs as ManifestStructSchema[] } : {}),
		...(Array.isArray(obj.enums) ? { enums: obj.enums as ManifestEnumSchema[] } : {}),
		entries,
		routes,
	};
}

export function loadSplitManifest(manifestPath: string): ClientSplitManifest {
	const absPath = path.resolve(manifestPath);
	if (!fs.existsSync(absPath)) {
		throw new Error(`Kelva split manifest not found: ${absPath}`);
	}
	const rawText = fs.readFileSync(absPath, 'utf8');
	let parsed: unknown;
	try {
		parsed = JSON.parse(rawText);
	} catch (err) {
		throw new Error(`Failed to parse Kelva split manifest "${absPath}": ${err instanceof Error ? err.message : String(err)}`);
	}
	return validateManifest(parsed, absPath);
}

export function getSplitEntryMap(manifest: ClientSplitManifest, chunkPrefix = DEFAULT_CHUNK_PREFIX): Record<string, string> {
	const map: Record<string, string> = {};
	for (const entry of manifest.entries) {
		if (!(entry.chunk_id in map)) {
			map[entry.chunk_id] = `${chunkPrefix}${entry.chunk_id}`;
		}
	}
	return map;
}

export function generateManifestModule(manifest: ClientSplitManifest): string {
	return [
		`export const protocolVersion = ${manifest.protocol_version};`,
		`export const buildHash = ${manifest.build_hash};`,
		`export const chunkBase = ${JSON.stringify(manifest.chunk_base)};`,
		`export const routes = ${JSON.stringify(manifest.routes)};`,
		`export const manifest = ${JSON.stringify(manifest)};`,
		'export default manifest;',
		'',
	].join('\n');
}
