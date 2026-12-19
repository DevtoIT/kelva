import type { Plugin } from 'vite';

import * as path from 'node:path';

import type { ParsedSourceInfo } from './split-analyze';
import type { ClientChunkEntry, ClientChunkKind, ClientRefBinding, ClientRouteEntry, ClientSplitManifest, ManifestImport, ManifestStoreBinding } from './split-manifest';

import { resolveSourcePath } from './split-analyze';
import { generateChunkModule } from './split-codegen';
import { DEFAULT_CHUNK_PREFIX, generateManifestModule, getSplitEntryMap, loadSplitManifest, MANIFEST_PROTOCOL_VERSION, validateManifest } from './split-manifest';

export type { ClientChunkEntry, ClientChunkKind, ClientRefBinding, ClientRouteEntry, ClientSplitManifest, ManifestImport, ManifestStoreBinding };
export { getSplitEntryMap, loadSplitManifest, MANIFEST_PROTOCOL_VERSION };

export interface KelvaSplitOptions {
	readonly manifestPath?: string | (() => string);
	readonly manifest?: ClientSplitManifest;
	readonly root?: string;
	readonly searchRoots?: readonly string[] | (() => readonly string[]);
	readonly chunkPrefix?: string;
	readonly manifestVirtualId?: string;
}

const DEFAULT_MANIFEST_VIRTUAL_ID = 'virtual:kelva/manifest';

export function kelvaSplit(options: KelvaSplitOptions): Plugin {
	if (options.manifest === undefined && options.manifestPath === undefined) {
		throw new Error('kelvaSplit() requires either "manifestPath" or "manifest"');
	}

	const chunkPrefix = options.chunkPrefix ?? DEFAULT_CHUNK_PREFIX;
	const manifestVirtualId = options.manifestVirtualId ?? DEFAULT_MANIFEST_VIRTUAL_ID;
	const resolvedManifestId = `\0${manifestVirtualId}`;
	const resolvedChunkPrefix = `\0${chunkPrefix}`;

	let viteRoot: string | null = null;
	let loadedManifest: ClientSplitManifest | null = null;
	let chunkEntries = new Map<string, ClientChunkEntry[]>();
	const sourceCache = new Map<string, ParsedSourceInfo | null>();
	const virtualToAbsSource = new Map<string, string>();

	function getManifestPath(): string | undefined {
		return typeof options.manifestPath === 'function' ? options.manifestPath() : options.manifestPath;
	}

	function getSearchRoots(): string[] {
		const roots: string[] = [];
		const extra = typeof options.searchRoots === 'function' ? options.searchRoots() : options.searchRoots;
		if (extra !== undefined) {
			for (const r of extra) {
				roots.push(path.resolve(r));
			}
		}
		if (options.root !== undefined) {
			roots.push(path.resolve(options.root));
			roots.push(path.resolve(options.root, 'src'));
		}
		if (viteRoot !== null) {
			roots.push(path.resolve(viteRoot));
			roots.push(path.resolve(viteRoot, 'src'));
		}
		const manifestPath = getManifestPath();
		if (manifestPath !== undefined) {
			roots.push(path.dirname(path.resolve(manifestPath)));
		}
		roots.push(process.cwd());
		roots.push(path.resolve(process.cwd(), 'src'));
		return roots;
	}

	function refreshManifest(): ClientSplitManifest {
		const manifestPath = getManifestPath();
		const manifest =
			options.manifest !== undefined
				? validateManifest(options.manifest, 'inline options.manifest')
				: loadSplitManifest(path.isAbsolute(manifestPath as string) ? (manifestPath as string) : path.resolve(options.root ?? viteRoot ?? process.cwd(), manifestPath as string));

		const grouped = new Map<string, ClientChunkEntry[]>();
		for (const entry of manifest.entries) {
			let list = grouped.get(entry.chunk_id);
			if (list === undefined) {
				list = [];
				grouped.set(entry.chunk_id, list);
			}
			list.push(entry);
		}

		loadedManifest = manifest;
		chunkEntries = grouped;
		sourceCache.clear();
		virtualToAbsSource.clear();
		return manifest;
	}

	function ensureManifest(): ClientSplitManifest {
		return loadedManifest ?? refreshManifest();
	}

	function registerVirtualSource(virtualId: string, entries: readonly ClientChunkEntry[]): void {
		if (virtualToAbsSource.has(virtualId)) {
			return;
		}
		const searchRoots = getSearchRoots();
		for (const entry of entries) {
			const absSource = resolveSourcePath(entry.source_file, searchRoots);
			if (absSource !== null) {
				virtualToAbsSource.set(virtualId, absSource);
				return;
			}
		}
	}

	return {
		name: 'kelva-split',
		configResolved(config): void {
			if (typeof config.root === 'string' && config.root.length > 0) {
				viteRoot = config.root;
			}
		},
		buildStart(): void {
			refreshManifest();
		},
		resolveId(source, importer) {
			if (source === manifestVirtualId) {
				return resolvedManifestId;
			}
			if (source.startsWith(chunkPrefix)) {
				ensureManifest();
				const rawId = source.slice(chunkPrefix.length);
				const chunkId = rawId.endsWith('.tsx') ? rawId.slice(0, -4) : rawId;
				const entries = chunkEntries.get(chunkId);
				if (entries !== undefined) {
					const virtualId = `${resolvedChunkPrefix}${chunkId}.tsx`;
					registerVirtualSource(virtualId, entries);
					return virtualId;
				}
			}
			if (importer !== undefined && !source.startsWith('\0') && !source.startsWith('virtual:')) {
				const absSource = virtualToAbsSource.get(importer);
				if (absSource !== undefined && typeof this.resolve === 'function') {
					return this.resolve(source, absSource, { skipSelf: true });
				}
			}
			return null;
		},
		async load(id): Promise<string | null> {
			if (id === resolvedManifestId) {
				return generateManifestModule(ensureManifest());
			}
			if (id.startsWith(resolvedChunkPrefix) && id.endsWith('.tsx')) {
				ensureManifest();
				const chunkId = id.slice(resolvedChunkPrefix.length, -4);
				const entries = chunkEntries.get(chunkId);
				if (entries === undefined) {
					return null;
				}
				registerVirtualSource(id, entries);
				return generateChunkModule(entries, getSearchRoots(), sourceCache);
			}
			return null;
		},
	};
}
