import type { Plugin, UserConfig } from 'vite';

import * as fs from 'node:fs';
import * as path from 'node:path';

import type { ClientSplitManifest } from './split';
import type { CompressibleOutput, RollupInputOption } from './utils';

import { kelvaJsx } from './jsx-transform';
import { getSplitEntryMap, kelvaSplit, loadSplitManifest } from './split';
import { DEFAULT_CHUNK_PREFIX } from './split-manifest';
import { collectTransitiveImports, emitPrecompressedAssets, isCompressibleFile, MIN_COMPRESS_BYTES, mergeUserInputs } from './utils';

export interface KelvaSsrOptions {
	readonly config?: string;
	readonly manifestPath?: string;
	readonly outDir?: string;
	readonly stylesheet?: string | false;
	readonly inlineCssThreshold?: number;
	readonly inlineLoader?: boolean;
	readonly nav?: boolean;
	readonly prefetch?: boolean;
	readonly root?: string;
	readonly chunkPrefix?: string;
	readonly manifestVirtualId?: string;
}

export interface KelvaSsrAssetManifest {
	readonly protocolVersion: number;
	readonly buildHash: number;
	readonly chunkBase: string;
	readonly loader: string;
	readonly inlineLoader?: string;
	readonly nav?: string;
	readonly prefetch?: string;
	readonly prefetchWorker?: string;
	readonly prefetchSw?: string;
	readonly style?: string;
	readonly stylesheets?: readonly string[];
	readonly routeStylesheets?: Readonly<Record<string, readonly string[]>>;
	readonly inlineCss?: Readonly<Record<string, string>>;
	readonly entries: Readonly<Record<string, string>>;
	readonly chunks: Readonly<Record<string, string>>;
	readonly deps: Readonly<Record<string, readonly string[]>>;
	readonly routes: Readonly<Record<string, readonly string[]>>;
	readonly routeLayouts: Readonly<Record<string, readonly string[]>>;
	readonly routePages: Readonly<Record<string, readonly string[]>>;
	readonly routeMounts: Readonly<Record<string, readonly string[]>>;
	readonly assets: Readonly<Record<string, string>>;
}

interface ConfigHints {
	readonly entry?: string;
	readonly outDir?: string;
	readonly chunkBase?: string;
	readonly manifestOut?: string;
}

interface BundleLikeItem {
	readonly type: 'chunk' | 'asset';
	readonly fileName: string;
	readonly name?: string;
	readonly names?: readonly string[];
	readonly isEntry?: boolean;
	readonly imports?: readonly string[];
	readonly code?: string;
	readonly source?: string | Uint8Array;
}

const VIRTUAL_SCHEMAS_ID = 'virtual:kelva/schemas';
const RESOLVED_SCHEMAS_ID = `\0${VIRTUAL_SCHEMAS_ID}`;
const VIRTUAL_LOADER_ID = 'virtual:kelva/loader';
const RESOLVED_LOADER_ID = `\0${VIRTUAL_LOADER_ID}`;
const VIRTUAL_NAV_ID = 'virtual:kelva/nav';
const RESOLVED_NAV_ID = `\0${VIRTUAL_NAV_ID}`;
const VIRTUAL_PREFETCH_ID = 'virtual:kelva/prefetch';
const RESOLVED_PREFETCH_ID = `\0${VIRTUAL_PREFETCH_ID}`;
const VIRTUAL_PREFETCH_WORKER_ID = 'virtual:kelva/prefetch-worker';
const RESOLVED_PREFETCH_WORKER_ID = `\0${VIRTUAL_PREFETCH_WORKER_ID}`;
const VIRTUAL_PREFETCH_SW_ID = 'virtual:kelva/prefetch-sw';
const RESOLVED_PREFETCH_SW_ID = `\0${VIRTUAL_PREFETCH_SW_ID}`;
const DEFAULT_MANIFEST_REL = '../gen/kelva-manifest.json';
const HASHED_ENTRY_NAMES = new Set(['loader', 'nav', 'prefetch', 'prefetch-worker']);

function readBuildConfigHints(configPath: string): ConfigHints {
	if (!fs.existsSync(configPath)) {
		return {};
	}
	const source = fs.readFileSync(configPath, 'utf8');
	const buildSectionMatch = /^\[build\][ \t]*\r?\n([\s\S]*?)(?=^\[|$(?![\s\S]))/m.exec(source);
	const sectionBody = buildSectionMatch?.[1] ?? '';
	const readKey = (key: string): string | undefined => {
		const m = new RegExp(`^${key}[ \\t]*=[ \\t]*(?:"([^"\\r\\n]*)"|'([^'\\r\\n]*)')`, 'm').exec(sectionBody);
		return m?.[1] ?? m?.[2];
	};
	return { entry: readKey('entry'), outDir: readKey('out_dir'), chunkBase: readKey('chunk_base'), manifestOut: readKey('manifest_out') };
}

interface ResolvedSsrPaths {
	readonly configPath: string | null;
	readonly configDir: string | null;
	readonly hints: ConfigHints;
	readonly manifestPath: string;
}

function resolveSsrPaths(options: KelvaSsrOptions, baseRoot: string): ResolvedSsrPaths {
	let configPath: string | null = null;
	let configDir: string | null = null;
	let hints: ConfigHints = {};

	if (options.config !== undefined && options.config.length > 0) {
		configPath = path.isAbsolute(options.config) ? options.config : path.resolve(baseRoot, options.config);
		configDir = path.dirname(configPath);
		hints = readBuildConfigHints(configPath);
	}

	let manifestPath: string;
	if (options.manifestPath !== undefined && options.manifestPath.length > 0) {
		manifestPath = path.isAbsolute(options.manifestPath) ? options.manifestPath : path.resolve(baseRoot, options.manifestPath);
	} else if (configDir !== null && hints.manifestOut !== undefined) {
		manifestPath = path.resolve(configDir, hints.manifestOut);
	} else if (configDir !== null && hints.outDir !== undefined) {
		manifestPath = path.resolve(configDir, hints.outDir, 'kelva-manifest.json');
	} else {
		manifestPath = path.resolve(baseRoot, DEFAULT_MANIFEST_REL);
	}

	return { configPath, configDir, hints, manifestPath };
}

function resolveSingleStylesheet(raw: string, searchRoots: readonly string[]): string | null {
	if (raw.length === 0) {
		return null;
	}
	if (path.isAbsolute(raw)) {
		return fs.existsSync(raw) ? raw : null;
	}
	for (const rootDir of searchRoots) {
		const candidate = path.resolve(rootDir, raw);
		if (fs.existsSync(candidate)) {
			return candidate;
		}
	}
	return null;
}

interface ResolvedStylesheets {
	readonly allPaths: readonly string[];
	readonly globalPaths: ReadonlySet<string>;
	readonly routePaths: ReadonlyMap<string, readonly string[]>;
}

function resolveStylesheets(stylesheetOpt: string | false | undefined, manifest: ClientSplitManifest, searchRoots: readonly string[]): ResolvedStylesheets {
	const allPaths: string[] = [];
	const globalPaths = new Set<string>();
	const routePaths = new Map<string, string[]>();
	if (stylesheetOpt === false) {
		return { allPaths, globalPaths, routePaths };
	}

	const seen = new Set<string>();
	const addPath = (raw: string): string | null => {
		const abs = resolveSingleStylesheet(raw, searchRoots);
		if (abs === null) {
			return null;
		}
		if (!seen.has(abs)) {
			seen.add(abs);
			allPaths.push(abs);
		}
		return abs;
	};

	const globalRaw: string[] = [];
	if (stylesheetOpt !== undefined) {
		globalRaw.push(stylesheetOpt);
	} else {
		if (manifest.stylesheet) {
			globalRaw.push(manifest.stylesheet);
		}
		if (manifest.stylesheets !== undefined) {
			globalRaw.push(...manifest.stylesheets);
		}
	}

	for (const raw of globalRaw) {
		const abs = addPath(raw);
		if (abs !== null) {
			globalPaths.add(abs);
		}
	}

	if (stylesheetOpt === undefined) {
		for (const route of manifest.routes) {
			if (route.not_found || route.stylesheets === undefined || route.stylesheets.length === 0) {
				continue;
			}
			const resolvedForRoute: string[] = [];
			for (const raw of route.stylesheets) {
				const abs = addPath(raw);
				if (abs !== null && !globalPaths.has(abs) && !resolvedForRoute.includes(abs)) {
					resolvedForRoute.push(abs);
				}
			}
			if (resolvedForRoute.length > 0) {
				routePaths.set(route.path, resolvedForRoute);
			}
		}
	}

	return { allPaths, globalPaths, routePaths };
}

function hasManifestSchemas(manifest: ClientSplitManifest): boolean {
	return (manifest.structs !== undefined && manifest.structs.length > 0) || (manifest.enums !== undefined && manifest.enums.length > 0);
}

function generateVirtualSchemasCode(manifest: ClientSplitManifest): string {
	if (!hasManifestSchemas(manifest)) {
		return 'export {};\n';
	}
	const structs = JSON.stringify(manifest.structs ?? []);
	const enums = JSON.stringify(manifest.enums ?? []);
	return ["import { registerManifestSchemas } from '@kelva/core/kbp';", `registerManifestSchemas(${structs}, ${enums});`, ''].join('\n');
}

function generateVirtualLoaderCode(): string {
	return ["import { runtime } from '@kelva/core/loader';", 'export { runtime };', ''].join('\n');
}

function generateVirtualNavCode(prefetchEnabled: boolean): string {
	const call = prefetchEnabled ? 'installStreamNavigation();' : 'installStreamNavigation({ prefetch: false });';
	return ["import { installStreamNavigation } from '@kelva/router/stream';", call, ''].join('\n');
}

function generateVirtualPrefetchCode(): string {
	return [
		"import { installNavExt } from '@kelva/core/lifecycle';",
		"import { installSpeculativePrefetch } from '@kelva/core/prefetch';",
		'installNavExt();',
		'installSpeculativePrefetch();',
		'',
	].join('\n');
}

function generateVirtualPrefetchWorkerCode(): string {
	return ["import '@kelva/core/prefetch-worker';", ''].join('\n');
}

function generateVirtualPrefetchSwCode(): string {
	return ["import '@kelva/core/prefetch-sw';", ''].join('\n');
}

interface RouteChunkMaps {
	readonly routes: Record<string, string[]>;
	readonly routeLayouts: Record<string, string[]>;
	readonly routePages: Record<string, string[]>;
	readonly routeMounts: Record<string, string[]>;
}

function addUnique(target: string[], items: readonly string[] | undefined): void {
	if (items === undefined) {
		return;
	}
	for (const item of items) {
		if (item.length > 0 && !target.includes(item)) {
			target.push(item);
		}
	}
}

function collectChunksForFiles(files: readonly string[] | undefined, chunksBySource: Map<string, string[]>): string[] {
	const collected: string[] = [];
	if (files === undefined) {
		return collected;
	}
	for (const sf of files) {
		if (sf.length === 0) {
			continue;
		}
		addUnique(collected, chunksBySource.get(sf));
	}
	return collected;
}

function buildRouteChunkMaps(manifest: ClientSplitManifest): RouteChunkMaps {
	const chunksBySource = new Map<string, string[]>();
	const mountChunkIds = new Set<string>();
	for (const entry of manifest.entries) {
		if (entry.kind === 'mount_hook' || entry.kind === 'effect_hook') {
			mountChunkIds.add(entry.chunk_id);
		}
		if (entry.source_file.length === 0) {
			continue;
		}
		const list = chunksBySource.get(entry.source_file) ?? [];
		if (!list.includes(entry.chunk_id)) {
			list.push(entry.chunk_id);
		}
		chunksBySource.set(entry.source_file, list);
	}

	const routes: Record<string, string[]> = {};
	const routeLayouts: Record<string, string[]> = {};
	const routePages: Record<string, string[]> = {};
	const routeMounts: Record<string, string[]> = {};

	for (const route of manifest.routes) {
		if (route.not_found) {
			continue;
		}

		const layouts = route.layout_chunks !== undefined ? [...route.layout_chunks] : collectChunksForFiles(route.layout_files, chunksBySource);
		const pages = route.page_chunks !== undefined ? [...route.page_chunks] : collectChunksForFiles([route.source_file, ...(route.component_files ?? [])], chunksBySource);

		const allChunks: string[] = [];
		addUnique(allChunks, layouts);
		addUnique(allChunks, pages);
		addUnique(allChunks, route.mount_chunks);

		const mounts = route.mount_chunks !== undefined ? [...route.mount_chunks] : allChunks.filter((id) => mountChunkIds.has(id));

		if (allChunks.length > 0) {
			routes[route.path] = allChunks;
		}
		if (layouts.length > 0) {
			routeLayouts[route.path] = layouts;
		}
		if (pages.length > 0) {
			routePages[route.path] = pages;
		}
		if (mounts.length > 0) {
			routeMounts[route.path] = mounts;
		}
	}

	return { routes, routeLayouts, routePages, routeMounts };
}

export function kelvaSsr(options: KelvaSsrOptions = {}): Plugin[] {
	const initialRoot = options.root !== undefined ? path.resolve(options.root) : process.cwd();
	let resolved = resolveSsrPaths(options, initialRoot);
	let viteRoot = initialRoot;
	let loadedManifest: ClientSplitManifest | null = null;
	const styleEntryNames = new Set<string>();
	const globalStyleEntryNames = new Set<string>();
	const routeStyleEntryMap = new Map<string, string[]>();

	function refresh(rootDir: string): ClientSplitManifest {
		resolved = resolveSsrPaths(options, rootDir);
		loadedManifest = loadSplitManifest(resolved.manifestPath);
		return loadedManifest;
	}

	function getBaseRoots(includeEntryPath = false): string[] {
		const roots: string[] = [];
		if (resolved.configDir !== null && resolved.hints.entry !== undefined) {
			const absEntry = path.resolve(resolved.configDir, resolved.hints.entry);
			roots.push(path.dirname(absEntry));
			if (includeEntryPath) {
				roots.push(absEntry);
			}
		}
		if (resolved.configDir !== null) {
			roots.push(resolved.configDir);
		}
		roots.push(path.resolve(viteRoot, 'src'), viteRoot);
		return roots;
	}

	const splitPlugin = kelvaSplit({
		manifestPath: () => resolved.manifestPath,
		root: options.root,
		searchRoots: () => getBaseRoots(true),
		chunkPrefix: options.chunkPrefix,
		manifestVirtualId: options.manifestVirtualId,
	});

	const ssrPlugin: Plugin = {
		name: 'kelva-ssr',
		config(userConfig: UserConfig): UserConfig {
			viteRoot = userConfig.root !== undefined && userConfig.root.length > 0 ? path.resolve(userConfig.root) : initialRoot;
			const manifest = refresh(viteRoot);
			const chunkBase = manifest.chunk_base.length > 0 ? manifest.chunk_base : (resolved.hints.chunkBase ?? '/_kv/');
			const input: Record<string, string> = { loader: VIRTUAL_LOADER_ID };

			const hasNav = manifest.has_nav !== false && options.nav !== false;
			if (hasNav) {
				input.nav = VIRTUAL_NAV_ID;
			}

			if (options.prefetch !== false) {
				if (!hasNav) {
					input.prefetch = VIRTUAL_PREFETCH_ID;
				}
				input['prefetch-worker'] = VIRTUAL_PREFETCH_WORKER_ID;
				input['prefetch-sw'] = VIRTUAL_PREFETCH_SW_ID;
			}

			const splitEntries = getSplitEntryMap(manifest, options.chunkPrefix);
			const reservedNames = new Set([...Object.keys(input), ...Object.keys(splitEntries)]);
			const styleRoots = [...getBaseRoots(), path.dirname(resolved.manifestPath)];
			const resolvedStyles = resolveStylesheets(options.stylesheet, manifest, styleRoots);
			styleEntryNames.clear();
			globalStyleEntryNames.clear();
			routeStyleEntryMap.clear();
			const entryByStylePath = new Map<string, string>();
			for (let i = 0; i < resolvedStyles.allPaths.length; i += 1) {
				const stylePath = resolvedStyles.allPaths[i];
				if (stylePath === undefined) {
					continue;
				}
				const isPrimaryGlobal = i === 0 && resolvedStyles.globalPaths.has(stylePath);
				let entryName: string;
				if (isPrimaryGlobal) {
					entryName = 'style';
				} else {
					const rawBase = path.basename(stylePath, path.extname(stylePath)).replace(/[^a-zA-Z0-9_-]/g, '-');
					entryName = rawBase.length > 0 && rawBase !== 'style' && !reservedNames.has(rawBase) && !styleEntryNames.has(rawBase) ? rawBase : `style-${i}`;
				}
				styleEntryNames.add(entryName);
				if (resolvedStyles.globalPaths.has(stylePath)) {
					globalStyleEntryNames.add(entryName);
				}
				entryByStylePath.set(stylePath, entryName);
				input[entryName] = stylePath;
			}
			for (const [routePath, absPaths] of resolvedStyles.routePaths) {
				const entryNames: string[] = [];
				for (const absPath of absPaths) {
					const entryName = entryByStylePath.get(absPath);
					if (entryName !== undefined && !entryNames.includes(entryName)) {
						entryNames.push(entryName);
					}
				}
				if (entryNames.length > 0) {
					routeStyleEntryMap.set(routePath, entryNames);
				}
			}

			Object.assign(input, splitEntries);

			const existingBuild = userConfig.build as
				| (UserConfig['build'] & {
						rolldownOptions?: { input?: RollupInputOption; preserveEntrySignatures?: 'strict' | 'allow-extension' | 'exports-only' | false; output?: Record<string, unknown> };
				  })
				| undefined;
			const mergedInput = mergeUserInputs(existingBuild?.rolldownOptions?.input, input);
			const existingOutput = existingBuild?.rolldownOptions?.output ?? {};

			return {
				base: userConfig.base ?? chunkBase,
				build: {
					outDir: userConfig.build?.outDir ?? options.outDir ?? 'dist',
					emptyOutDir: userConfig.build?.emptyOutDir ?? true,
					modulePreload: userConfig.build?.modulePreload ?? false,
					...(userConfig.build?.watch && userConfig.build.minify === undefined ? { minify: false } : {}),
					rolldownOptions: {
						input: mergedInput,
						preserveEntrySignatures: existingBuild?.rolldownOptions?.preserveEntrySignatures ?? 'strict',
						output: {
							format: 'es',
							entryFileNames: (chunkInfo: { readonly name: string }): string => {
								if (HASHED_ENTRY_NAMES.has(chunkInfo.name)) {
									return '[name].[hash].js';
								}
								if (chunkInfo.name === 'prefetch-sw') {
									return 'prefetch-sw.js';
								}
								return '[name].js';
							},
							chunkFileNames: 'chunk-[hash].js',
							assetFileNames: '[name].[hash][extname]',
							...existingOutput,
						},
					},
				} as UserConfig['build'],
			};
		},
		configResolved(config): void {
			if (typeof config.root === 'string' && config.root.length > 0) {
				viteRoot = path.resolve(config.root);
			}
		},
		buildStart(): void {
			refresh(viteRoot);
			this.addWatchFile(resolved.manifestPath);
			if (resolved.configPath !== null) {
				this.addWatchFile(resolved.configPath);
			}
		},
		resolveId(source): string | null {
			if (source === VIRTUAL_SCHEMAS_ID) {
				return RESOLVED_SCHEMAS_ID;
			}
			if (source === VIRTUAL_LOADER_ID) {
				return RESOLVED_LOADER_ID;
			}
			if (source === VIRTUAL_NAV_ID) {
				return RESOLVED_NAV_ID;
			}
			if (source === VIRTUAL_PREFETCH_ID) {
				return RESOLVED_PREFETCH_ID;
			}
			if (source === VIRTUAL_PREFETCH_WORKER_ID) {
				return RESOLVED_PREFETCH_WORKER_ID;
			}
			if (source === VIRTUAL_PREFETCH_SW_ID) {
				return RESOLVED_PREFETCH_SW_ID;
			}
			return null;
		},
		load(id): string | null {
			if (id === RESOLVED_SCHEMAS_ID) {
				return generateVirtualSchemasCode(loadedManifest ?? refresh(viteRoot));
			}
			if (id === RESOLVED_LOADER_ID) {
				return generateVirtualLoaderCode();
			}
			if (id === RESOLVED_NAV_ID) {
				return generateVirtualNavCode(options.prefetch !== false);
			}
			if (id === RESOLVED_PREFETCH_ID) {
				return generateVirtualPrefetchCode();
			}
			if (id === RESOLVED_PREFETCH_WORKER_ID) {
				return generateVirtualPrefetchWorkerCode();
			}
			if (id === RESOLVED_PREFETCH_SW_ID) {
				return generateVirtualPrefetchSwCode();
			}
			return null;
		},
		generateBundle: {
			order: 'post',
			handler(_outputOptions, rawBundle): void {
				const bundle = rawBundle as unknown as Record<string, BundleLikeItem>;
				const manifest = loadedManifest ?? refresh(viteRoot);
				const chunkIds = new Set(manifest.entries.map((entry) => entry.chunk_id));
				let loaderFile = 'loader.js';
				let inlineLoader: string | undefined;
				const inlineLoaderEnabled = options.inlineLoader !== false;
				let navFile: string | undefined;
				let prefetchFile: string | undefined;
				let prefetchWorkerFile: string | undefined;
				let prefetchSwFile: string | undefined;
				let styleFile: string | undefined;
				const cssFiles: string[] = [];
				const cssByEntryName = new Map<string, string>();
				const inlineCss: Record<string, string> = {};
				const entries: Record<string, string> = {};
				const chunks: Record<string, string> = {};
				const deps: Record<string, string[]> = {};
				const assets: Record<string, string> = {};
				const shouldPrecompress = !this.meta.watchMode;
				const compressibleOutputs: CompressibleOutput[] = [];
				const inlineCssThreshold = options.inlineCssThreshold !== undefined && options.inlineCssThreshold > 0 ? options.inlineCssThreshold : 0;

				for (const item of Object.values(bundle)) {
					if (item.type === 'chunk') {
						if (item.isEntry && item.name !== undefined && styleEntryNames.has(item.name) && (item.code === undefined || item.code.trim().length === 0)) {
							delete rawBundle[item.fileName];
							continue;
						}
						if (item.isEntry && item.name === 'loader') {
							loaderFile = item.fileName;
							deps.loader = collectTransitiveImports(item.fileName, bundle);
							if (inlineLoaderEnabled && item.code !== undefined && deps.loader.length === 0) {
								inlineLoader = item.code.trim();
							}
						} else if (item.isEntry && item.name === 'nav') {
							navFile = item.fileName;
							deps.nav = collectTransitiveImports(item.fileName, bundle);
						} else if (item.isEntry && item.name === 'prefetch') {
							prefetchFile = item.fileName;
						} else if (item.isEntry && item.name === 'prefetch-worker') {
							prefetchWorkerFile = item.fileName;
						} else if (item.isEntry && item.name === 'prefetch-sw') {
							prefetchSwFile = item.fileName;
						} else if (item.isEntry && item.name !== undefined && chunkIds.has(item.name)) {
							chunks[item.name] = item.fileName;
							const transitive = collectTransitiveImports(item.fileName, bundle);
							if (transitive.length > 0) {
								deps[item.name] = transitive;
							}
						}
						assets[item.name ?? item.fileName] = item.fileName;
						if (shouldPrecompress && item.code !== undefined && isCompressibleFile(item.fileName)) {
							const raw = Buffer.from(item.code, 'utf8');
							if (raw.byteLength >= MIN_COMPRESS_BYTES) {
								compressibleOutputs.push({ fileName: item.fileName, raw });
							}
						}
					} else if (item.type === 'asset') {
						if (item.fileName.endsWith('.css')) {
							cssFiles.push(item.fileName);
							const candidateNames = item.names !== undefined && item.names.length > 0 ? item.names : item.name !== undefined ? [item.name] : [];
							for (const candidate of candidateNames) {
								if (candidate.endsWith('.css')) {
									const base = candidate.slice(0, -4);
									if (styleEntryNames.has(base)) {
										cssByEntryName.set(base, item.fileName);
									}
								}
							}
							if (inlineCssThreshold > 0 && item.source !== undefined) {
								const cssText = typeof item.source === 'string' ? item.source : Buffer.from(item.source).toString('utf8');
								if (Buffer.byteLength(cssText, 'utf8') <= inlineCssThreshold) {
									inlineCss[item.fileName] = cssText;
								}
							}
						}
						assets[item.name ?? item.fileName] = item.fileName;
						if (shouldPrecompress && item.source !== undefined && isCompressibleFile(item.fileName)) {
							const raw = typeof item.source === 'string' ? Buffer.from(item.source, 'utf8') : Buffer.from(item.source);
							if (raw.byteLength >= MIN_COMPRESS_BYTES) {
								compressibleOutputs.push({ fileName: item.fileName, raw });
							}
						}
					}
				}

				const routeOnlyCssFiles = new Set<string>();
				for (const [entryName, fileName] of cssByEntryName) {
					if (!globalStyleEntryNames.has(entryName)) {
						routeOnlyCssFiles.add(fileName);
					}
				}
				const globalCssFiles = cssFiles.filter((fileName) => !routeOnlyCssFiles.has(fileName));
				if (globalStyleEntryNames.has('style')) {
					styleFile = cssByEntryName.get('style') ?? globalCssFiles[0];
				} else {
					styleFile = globalCssFiles[0];
				}

				const routeStylesheets: Record<string, string[]> = {};
				for (const [routePath, entryNames] of routeStyleEntryMap) {
					const files: string[] = [];
					for (const entryName of entryNames) {
						const cssFile = cssByEntryName.get(entryName);
						if (cssFile !== undefined && !files.includes(cssFile)) {
							files.push(cssFile);
						}
					}
					if (files.length > 0) {
						routeStylesheets[routePath] = files;
					}
				}

				entries.loader = loaderFile;
				if (navFile !== undefined) {
					entries.nav = navFile;
				}
				if (styleFile !== undefined) {
					entries.style = styleFile;
				}
				if (prefetchFile !== undefined) {
					entries.prefetch = prefetchFile;
				}
				if (prefetchWorkerFile !== undefined) {
					entries.prefetchWorker = prefetchWorkerFile;
				}
				if (prefetchSwFile !== undefined) {
					entries.prefetchSw = prefetchSwFile;
				}

				const { routes, routeLayouts, routePages, routeMounts } = buildRouteChunkMaps(manifest);

				const assetManifest: KelvaSsrAssetManifest = {
					protocolVersion: manifest.protocol_version,
					buildHash: manifest.build_hash,
					chunkBase: manifest.chunk_base,
					loader: loaderFile,
					...(inlineLoader !== undefined ? { inlineLoader } : {}),
					...(navFile !== undefined ? { nav: navFile } : {}),
					...(prefetchFile !== undefined ? { prefetch: prefetchFile } : {}),
					...(prefetchWorkerFile !== undefined ? { prefetchWorker: prefetchWorkerFile } : {}),
					...(prefetchSwFile !== undefined ? { prefetchSw: prefetchSwFile } : {}),
					...(styleFile !== undefined ? { style: styleFile } : {}),
					...(globalCssFiles.length > 1 ? { stylesheets: globalCssFiles } : {}),
					...(Object.keys(routeStylesheets).length > 0 ? { routeStylesheets } : {}),
					...(Object.keys(inlineCss).length > 0 ? { inlineCss } : {}),
					entries,
					chunks,
					deps,
					routes,
					routeLayouts,
					routePages,
					routeMounts,
					assets,
				};

				const manifestSource = JSON.stringify(assetManifest);
				this.emitFile({ type: 'asset', fileName: 'asset-manifest.json', source: manifestSource });
				if (shouldPrecompress) {
					const manifestBuf = Buffer.from(manifestSource, 'utf8');
					if (manifestBuf.byteLength >= MIN_COMPRESS_BYTES) {
						compressibleOutputs.push({ fileName: 'asset-manifest.json', raw: manifestBuf });
					}

					emitPrecompressedAssets((file) => this.emitFile(file), compressibleOutputs, bundle);
				}
			},
		},
	};

	const chunkPrefix = options.chunkPrefix ?? DEFAULT_CHUNK_PREFIX;
	const jsxPlugin = kelvaJsx({ allowVirtualPrefixes: [`\0${chunkPrefix}`, '\0kelva:split:'] });

	return [ssrPlugin, splitPlugin, jsxPlugin];
}
