import * as fs from 'node:fs';
import * as path from 'node:path';
import * as zlib from 'node:zlib';

export const DEFAULT_EXCLUDE = /(?:^|[/\\])node_modules(?:[/\\]|$)/;

export function matchesPattern(id: string, pattern: RegExp | readonly RegExp[]): boolean {
	if (Array.isArray(pattern)) {
		return pattern.some((re) => re.test(id));
	}
	return (pattern as RegExp).test(id);
}

export function stripIdQuery(id: string): string {
	const queryIdx = id.indexOf('?');
	const hashIdx = id.indexOf('#');
	if (queryIdx === -1 && hashIdx === -1) {
		return id;
	}
	if (queryIdx === -1) {
		return id.slice(0, hashIdx);
	}
	if (hashIdx === -1) {
		return id.slice(0, queryIdx);
	}
	return id.slice(0, Math.min(queryIdx, hashIdx));
}

export type RollupInputOption = string | readonly string[] | Readonly<Record<string, string>>;

export interface BundleImportItem {
	readonly type: 'chunk' | 'asset';
	readonly imports?: readonly string[];
}

export function toPosixPath(filePath: string): string {
	return filePath.replace(/\\/g, '/');
}

export function isPathInsideDir(filePath: string, dir: string): boolean {
	const rel = path.relative(dir, path.resolve(filePath));
	return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
}

export function resolveExistingFile(filePath: string, searchRoots: readonly string[]): string | null {
	if (filePath.length === 0) {
		return null;
	}
	if (path.isAbsolute(filePath)) {
		return fs.existsSync(filePath) ? filePath : null;
	}
	for (const rootDir of searchRoots) {
		const candidate = path.resolve(rootDir, filePath);
		if (fs.existsSync(candidate)) {
			return candidate;
		}
	}
	return null;
}

export function resolveDirWithFallback(explicit: string | undefined, root: string, primaryRel: string, fallbackRel: string): string {
	if (explicit !== undefined) {
		return path.isAbsolute(explicit) ? explicit : path.resolve(root, explicit);
	}
	const primary = path.resolve(root, primaryRel);
	if (fs.existsSync(primary)) {
		return primary;
	}
	const fallback = path.resolve(root, fallbackRel);
	return fs.existsSync(fallback) ? fallback : primary;
}

export function escapeHtmlText(value: string): string {
	return value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

export function escapeHtmlAttr(value: string): string {
	return escapeHtmlText(value).replace(/"/g, '&quot;');
}

export function mergeUserInputs(userInput: RollupInputOption | undefined, pluginInput: Record<string, string>, pluginPrecedence = true): Record<string, string> {
	if (userInput === undefined) {
		return pluginInput;
	}
	const normalized: Record<string, string> = {};
	if (typeof userInput === 'string') {
		normalized[path.basename(userInput, path.extname(userInput))] = userInput;
	} else if (Array.isArray(userInput)) {
		for (const entry of userInput) {
			normalized[path.basename(entry, path.extname(entry))] = entry;
		}
	} else {
		Object.assign(normalized, userInput);
	}
	return pluginPrecedence ? Object.assign(normalized, pluginInput) : Object.assign({ ...pluginInput }, normalized);
}

export function collectTransitiveImports(entryFile: string, bundle: Record<string, BundleImportItem>): string[] {
	const visited = new Set<string>([entryFile]);
	const result: string[] = [];
	const stack: string[] = [];
	const root = bundle[entryFile];
	if (root?.type === 'chunk' && root.imports !== undefined) {
		for (const imp of root.imports) {
			stack.push(imp);
		}
	}
	while (stack.length > 0) {
		const next = stack.pop();
		if (next === undefined || visited.has(next)) {
			continue;
		}
		visited.add(next);
		result.push(next);
		const item = bundle[next];
		if (item?.type === 'chunk' && item.imports !== undefined) {
			for (const imp of item.imports) {
				if (!visited.has(imp)) {
					stack.push(imp);
				}
			}
		}
	}
	return result;
}

const COMPRESSIBLE_EXTS = new Set(['.js', '.mjs', '.css', '.json', '.svg', '.html']);
export const MIN_COMPRESS_BYTES = 512;

export interface CompressibleOutput {
	readonly fileName: string;
	readonly raw: Buffer;
}

export interface CompressibleBundleItem {
	readonly type: 'chunk' | 'asset';
	readonly fileName: string;
	readonly code?: string;
	readonly source?: string | Uint8Array;
}

type ZstdCompressSync = (buf: zlib.InputType, options?: { readonly params?: Record<number, number> }) => Buffer;
const zstdCompressSync = (zlib as unknown as { readonly zstdCompressSync?: ZstdCompressSync }).zstdCompressSync;
const zstdLevelParam = (zlib.constants as unknown as { readonly ZSTD_c_compressionLevel?: number }).ZSTD_c_compressionLevel;

export function isCompressibleFile(fileName: string): boolean {
	return COMPRESSIBLE_EXTS.has(path.extname(fileName).toLowerCase());
}

export function collectCompressibleOutputs(bundle: Readonly<Record<string, CompressibleBundleItem>>): CompressibleOutput[] {
	const outputs: CompressibleOutput[] = [];
	for (const item of Object.values(bundle)) {
		if (!isCompressibleFile(item.fileName)) {
			continue;
		}
		let raw: Buffer | null = null;
		if (item.type === 'chunk' && item.code !== undefined) {
			raw = Buffer.from(item.code, 'utf8');
		} else if (item.type === 'asset' && item.source !== undefined) {
			raw = typeof item.source === 'string' ? Buffer.from(item.source, 'utf8') : Buffer.from(item.source);
		}
		if (raw !== null && raw.byteLength >= MIN_COMPRESS_BYTES) {
			outputs.push({ fileName: item.fileName, raw });
		}
	}
	return outputs;
}

export function emitPrecompressedAssets(
	emitFile: (file: { readonly type: 'asset'; readonly fileName: string; readonly source: Uint8Array }) => void,
	outputs: readonly CompressibleOutput[],
	existingBundle?: Readonly<Record<string, unknown>>,
): void {
	for (const { fileName, raw } of outputs) {
		const brName = `${fileName}.br`;
		if (existingBundle === undefined || !(brName in existingBundle)) {
			const br = zlib.brotliCompressSync(raw, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11 } });
			if (br.byteLength < raw.byteLength) {
				emitFile({ type: 'asset', fileName: brName, source: br });
			}
		}

		const gzName = `${fileName}.gz`;
		if (existingBundle === undefined || !(gzName in existingBundle)) {
			const gz = zlib.gzipSync(raw, { level: 9 });
			if (gz.byteLength < raw.byteLength) {
				emitFile({ type: 'asset', fileName: gzName, source: gz });
			}
		}

		const zstName = `${fileName}.zst`;
		if (typeof zstdCompressSync === 'function' && (existingBundle === undefined || !(zstName in existingBundle))) {
			try {
				const zst = zstdLevelParam !== undefined ? zstdCompressSync(raw, { params: { [zstdLevelParam]: 19 } }) : zstdCompressSync(raw);
				if (zst.byteLength < raw.byteLength) {
					emitFile({ type: 'asset', fileName: zstName, source: zst });
				}
			} catch {
				// Gracefully skip zstd if runtime zlib does not support it.
			}
		}
	}
}
