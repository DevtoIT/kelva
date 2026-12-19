import type { CompileOptions } from '@mdx-js/mdx';
import type { ExistingRawSourceMap } from 'rolldown';
import type { Plugin } from 'vite';

import { DEFAULT_EXCLUDE, matchesPattern, stripIdQuery } from './utils';

export type MdxFrontmatterPrimitive = string | number | boolean | null;
export type MdxFrontmatterValue = MdxFrontmatterPrimitive | readonly MdxFrontmatterPrimitive[];

export interface ParsedMdxFrontmatter {
	readonly meta: Readonly<Record<string, MdxFrontmatterValue>> | null;
	readonly body: string;
}

export interface KelvaMdxOptions {
	readonly include?: RegExp | readonly RegExp[];
	readonly exclude?: RegExp | readonly RegExp[];
	readonly jsxImportSource?: string;
	readonly remarkPlugins?: CompileOptions['remarkPlugins'];
	readonly rehypePlugins?: CompileOptions['rehypePlugins'];
}

export interface KelvaMdxTransformResult {
	readonly code: string;
	readonly map: ExistingRawSourceMap | null;
	readonly moduleType: 'tsx';
}

const DEFAULT_INCLUDE = /\.mdx$/;
const DEFAULT_JSX_IMPORT_SOURCE = '@kelva/core';
const NUMBER_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;
const KEY_VALUE_RE = /^([A-Za-z_][A-Za-z0-9_-]*)[ \t]*:[ \t]*(.*)$/;
const BLOCK_ARRAY_ITEM_RE = /^[ \t]+-[ \t]+(.*)$/;
const PRAGMA_PREFIX_RE = /^(?:\/\*@[^*]*\*\/\r?\n)+/;
const EXISTING_META_EXPORT_RE = /\bexport\s+(?:const|let|var)\s+meta\b/;

function parseYamlScalar(raw: string): MdxFrontmatterPrimitive {
	const trimmed = raw.trim();
	if (trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')) {
		try {
			return JSON.parse(trimmed) as string;
		} catch {
			return trimmed.slice(1, -1);
		}
	}
	if (trimmed.length >= 2 && trimmed.startsWith("'") && trimmed.endsWith("'")) {
		return trimmed.slice(1, -1).replace(/''/g, "'");
	}
	const commentIdx = trimmed.search(/[ \t]+#/);
	const value = commentIdx === -1 ? trimmed : trimmed.slice(0, commentIdx).trimEnd();
	if (value === 'true') {
		return true;
	}
	if (value === 'false') {
		return false;
	}
	if (value === 'null' || value === '~') {
		return null;
	}
	if (NUMBER_RE.test(value)) {
		const num = Number(value);
		if (Number.isFinite(num)) {
			return num;
		}
	}
	return value;
}

function parseYamlInlineArray(raw: string): MdxFrontmatterPrimitive[] {
	const inner = raw.slice(1, -1).trim();
	if (inner.length === 0) {
		return [];
	}

	const items: MdxFrontmatterPrimitive[] = [];
	let current = '';
	let inSingle = false;
	let inDouble = false;
	let escaped = false;

	for (let i = 0; i < inner.length; i += 1) {
		const ch = inner[i];
		if (ch === undefined) {
			continue;
		}
		if (escaped) {
			current += ch;
			escaped = false;
			continue;
		}
		if (inDouble && ch === '\\') {
			current += ch;
			escaped = true;
			continue;
		}
		if (!inSingle && ch === '"') {
			inDouble = !inDouble;
			current += ch;
			continue;
		}
		if (!inDouble && ch === "'") {
			inSingle = !inSingle;
			current += ch;
			continue;
		}
		if (!inSingle && !inDouble && ch === ',') {
			if (current.trim().length > 0) {
				items.push(parseYamlScalar(current));
			}
			current = '';
			continue;
		}
		current += ch;
	}

	if (current.trim().length > 0) {
		items.push(parseYamlScalar(current));
	}

	return items;
}

export function parseMdxFrontmatter(source: string): ParsedMdxFrontmatter {
	const normalized = source.startsWith('\uFEFF') ? source.slice(1) : source;
	const openMatch = /^---[ \t]*\r?\n/.exec(normalized);
	if (openMatch === null) {
		return { meta: null, body: source };
	}

	const rest = normalized.slice(openMatch[0].length);
	const lines = rest.split(/\r?\n/);
	let closeLineIdx = -1;
	for (let i = 0; i < lines.length; i += 1) {
		const line = lines[i];
		if (line !== undefined && /^---[ \t]*$/.test(line)) {
			closeLineIdx = i;
			break;
		}
	}

	if (closeLineIdx === -1) {
		return { meta: null, body: source };
	}

	const frontmatterLines = lines.slice(0, closeLineIdx);
	const body = lines.slice(closeLineIdx + 1).join('\n');
	const meta = Object.create(null) as Record<string, MdxFrontmatterValue>;
	let currentArray: MdxFrontmatterPrimitive[] | null = null;

	for (const line of frontmatterLines) {
		const trimmed = line.trim();
		if (trimmed.length === 0 || trimmed.startsWith('#')) {
			continue;
		}

		if (currentArray !== null) {
			const itemMatch = BLOCK_ARRAY_ITEM_RE.exec(line);
			if (itemMatch !== null && itemMatch[1] !== undefined) {
				currentArray.push(parseYamlScalar(itemMatch[1]));
				continue;
			}
			currentArray = null;
		}

		const kvMatch = KEY_VALUE_RE.exec(line);
		if (kvMatch === null || kvMatch[1] === undefined || kvMatch[2] === undefined) {
			continue;
		}

		const key = kvMatch[1];
		const rawValue = kvMatch[2].trim();
		if (rawValue.length === 0) {
			const list: MdxFrontmatterPrimitive[] = [];
			meta[key] = list;
			currentArray = list;
		} else if (rawValue.startsWith('[') && rawValue.endsWith(']')) {
			meta[key] = parseYamlInlineArray(rawValue);
		} else {
			meta[key] = parseYamlScalar(rawValue);
		}
	}

	return { meta, body };
}

function injectMetaExport(compiled: string, meta: Readonly<Record<string, MdxFrontmatterValue>>): string {
	if (EXISTING_META_EXPORT_RE.test(compiled)) {
		return compiled;
	}
	const exportLine = `export const meta = ${JSON.stringify(meta)};\n`;
	const pragmaMatch = PRAGMA_PREFIX_RE.exec(compiled);
	if (pragmaMatch !== null) {
		const idx = pragmaMatch[0].length;
		return `${compiled.slice(0, idx)}${exportLine}${compiled.slice(idx)}`;
	}
	return `${exportLine}${compiled}`;
}

interface MdxRuntimeDeps {
	readonly compile: typeof import('@mdx-js/mdx').compile;
	readonly remarkGfm: unknown;
	readonly SourceMapGenerator?: CompileOptions['SourceMapGenerator'];
}

let cachedMdxDeps: Promise<MdxRuntimeDeps> | null = null;

async function loadMdxDeps(): Promise<MdxRuntimeDeps> {
	if (cachedMdxDeps !== null) {
		return cachedMdxDeps;
	}
	cachedMdxDeps = (async () => {
		let mdxMod: typeof import('@mdx-js/mdx');
		try {
			mdxMod = await import('@mdx-js/mdx');
		} catch (err) {
			throw new Error(`@kelva/vite MDX support requires "@mdx-js/mdx" to be installed (${err instanceof Error ? err.message : String(err)})`);
		}
		let remarkGfmPlugin: unknown = null;
		try {
			const gfmMod = await import('remark-gfm');
			remarkGfmPlugin = gfmMod.default;
		} catch {
			remarkGfmPlugin = null;
		}
		let smg: CompileOptions['SourceMapGenerator'];
		try {
			const smMod = await import('source-map');
			smg = smMod.SourceMapGenerator;
		} catch {
			smg = undefined;
		}
		return { compile: mdxMod.compile, remarkGfm: remarkGfmPlugin, SourceMapGenerator: smg };
	})();
	return cachedMdxDeps;
}

export async function compileKelvaMdx(code: string, id = 'file.mdx', options: KelvaMdxOptions = {}): Promise<KelvaMdxTransformResult> {
	const cleanId = stripIdQuery(id);
	const { meta, body } = parseMdxFrontmatter(code);
	const { compile, remarkGfm, SourceMapGenerator } = await loadMdxDeps();
	const extraRemark = options.remarkPlugins;
	const baseRemark = remarkGfm !== null ? [remarkGfm] : [];
	const remarkPlugins = (extraRemark !== undefined && extraRemark !== null ? [...baseRemark, ...extraRemark] : baseRemark) as CompileOptions['remarkPlugins'];

	const compileOptions: CompileOptions = {
		jsx: true,
		jsxImportSource: options.jsxImportSource ?? DEFAULT_JSX_IMPORT_SOURCE,
		remarkPlugins,
		...(SourceMapGenerator !== undefined ? { SourceMapGenerator } : {}),
	};
	if (options.rehypePlugins !== undefined && options.rehypePlugins !== null) {
		compileOptions.rehypePlugins = options.rehypePlugins;
	}

	const vfile = await compile({ value: body, path: cleanId }, compileOptions);
	const compiled = String(vfile);
	const output = meta !== null ? injectMetaExport(compiled, meta) : compiled;
	const rawMap = (vfile as unknown as { map?: ExistingRawSourceMap }).map ?? null;
	return { code: output, map: rawMap, moduleType: 'tsx' };
}

export function kelvaMdx(options: KelvaMdxOptions = {}): Plugin {
	const include = options.include ?? DEFAULT_INCLUDE;
	const exclude = options.exclude ?? DEFAULT_EXCLUDE;

	return {
		name: 'kelva-mdx',
		enforce: 'pre',
		async transform(code, id) {
			if (id.startsWith('\0')) {
				return null;
			}
			const cleanId = stripIdQuery(id);
			if (!matchesPattern(cleanId, include) || matchesPattern(cleanId, exclude)) {
				return null;
			}
			return compileKelvaMdx(code, cleanId, options);
		},
	};
}
