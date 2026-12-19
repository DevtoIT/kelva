import type { Plugin } from 'vite';

import * as fs from 'node:fs';
import * as path from 'node:path';

import { collectCompressibleOutputs, collectTransitiveImports, emitPrecompressedAssets, isPathInsideDir, toPosixPath } from './utils';

export interface KelvaRoutesOptions {
	readonly routesDir?: string;
	readonly dts?: string | false;
	readonly virtualId?: string;
}

interface LayoutFile {
	readonly relFile: string;
	readonly absFile: string;
	readonly prefixPath: string;
}

interface ScannedDir {
	readonly relDir: string;
	readonly urlPath: string;
	readonly collisionKey: string;
	readonly hasCatchAllAfterSegmentError: string | null;
	layout?: LayoutFile;
	layoutReset?: LayoutFile;
	readonly namedLayouts: Map<string, LayoutFile>;
}

interface DiscoveredPage {
	readonly relDir: string;
	readonly relFile: string;
	readonly absFile: string;
	readonly urlPath: string;
	readonly collisionKey: string;
	readonly layoutName: string | null;
	readonly notFound: boolean;
}

interface ResolvedRouteEntry {
	readonly id: string;
	readonly path: string;
	readonly absFile: string;
	readonly notFound: boolean;
	readonly layouts: readonly LayoutFile[];
}

interface GeneratedRoutesOutput {
	readonly code: string;
	readonly dts: string;
}

interface RouteBundleChunk {
	readonly type: 'chunk';
	readonly fileName: string;
	readonly facadeModuleId?: string | null;
	readonly modules?: Readonly<Record<string, unknown>>;
	readonly imports?: readonly string[];
	readonly viteMetadata?: { readonly importedCss?: ReadonlySet<string> };
	code: string;
}

interface RouteBundleAsset {
	readonly type: 'asset';
	readonly fileName: string;
	source: string | Uint8Array;
}

type RouteBundleItem = RouteBundleChunk | RouteBundleAsset;

const DEFAULT_ROUTES_DIR = 'src/routes';
const FALLBACK_ROUTES_DIR = 'routes';
const DEFAULT_VIRTUAL_ID = 'virtual:kelva/routes';
const ROUTE_CHUNKS_PLACEHOLDER = '{"__kv_rc__":1}';
const ROUTE_CHUNKS_PLACEHOLDER_RE = /(['"`])\{\\?"__kv_rc__\\?":1\}\1/g;
const HEAD_CLOSE_RE = /<\/head>/i;

const INDEX_NAMED_RE = /^index@([^/@!]+)\.(?:tsx|mdx)$/;
const LAYOUT_NAMED_RE = /^layout-([^/@!]+)\.tsx$/;
const GROUP_SEGMENT_RE = /^\([^/]+\)$/;
const CATCH_ALL_SEGMENT_RE = /^\[\.\.\.([^/\]]+)\]$/;
const PARAM_SEGMENT_RE = /^\[([^/\]]+)\]$/;

function parentRelDir(relDir: string): string | null {
	if (relDir === '') {
		return null;
	}
	const idx = relDir.lastIndexOf('/');
	return idx === -1 ? '' : relDir.slice(0, idx);
}

function analyzeDirSegments(relDir: string): { readonly urlPath: string; readonly collisionKey: string; readonly catchAllError: string | null } {
	if (relDir === '') {
		return { urlPath: '/', collisionKey: '/', catchAllError: null };
	}

	const folderSegments = relDir.split('/');
	const urlSegments: string[] = [];
	const collisionSegments: string[] = [];
	let seenCatchAll: string | null = null;
	let catchAllError: string | null = null;

	for (const segment of folderSegments) {
		if (GROUP_SEGMENT_RE.test(segment)) {
			continue;
		}
		if (seenCatchAll !== null) {
			catchAllError = `Catch-all segment "${seenCatchAll}" must be the final URL segment (found "${segment}" after it)`;
		}
		const catchAllMatch = CATCH_ALL_SEGMENT_RE.exec(segment);
		if (catchAllMatch !== null) {
			const name = catchAllMatch[1];
			if (name !== undefined) {
				seenCatchAll = segment;
				urlSegments.push(`*${name}`);
				collisionSegments.push('*');
				continue;
			}
		}
		const paramMatch = PARAM_SEGMENT_RE.exec(segment);
		if (paramMatch !== null && !segment.startsWith('[...')) {
			const name = paramMatch[1];
			if (name !== undefined) {
				urlSegments.push(`:${name}`);
				collisionSegments.push(':');
				continue;
			}
		}
		urlSegments.push(segment);
		collisionSegments.push(segment);
	}

	const urlPath = urlSegments.length === 0 ? '/' : `/${urlSegments.join('/')}`;
	const collisionKey = collisionSegments.length === 0 ? '/' : `/${collisionSegments.join('/')}`;
	return { urlPath, collisionKey, catchAllError };
}

function scanRoutesDirectory(absRoutesDir: string): { readonly dirs: Map<string, ScannedDir>; readonly pages: DiscoveredPage[] } {
	if (!fs.existsSync(absRoutesDir)) {
		throw new Error(`Kelva routes directory not found: ${absRoutesDir}`);
	}

	const dirs = new Map<string, ScannedDir>();
	const pages: DiscoveredPage[] = [];
	const visitedDirs = new Set<string>();

	function walk(absDir: string, relDir: string): void {
		let canonDir = absDir;
		try {
			canonDir = fs.realpathSync(absDir);
		} catch {}
		if (visitedDirs.has(canonDir)) {
			throw new Error(`Symlink cycle detected in routes directory: ${absDir}`);
		}
		visitedDirs.add(canonDir);

		const { urlPath, collisionKey, catchAllError } = analyzeDirSegments(relDir);
		const scanned: ScannedDir = { relDir, urlPath, collisionKey, hasCatchAllAfterSegmentError: catchAllError, namedLayouts: new Map() };
		dirs.set(relDir, scanned);

		const entries = fs.readdirSync(absDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));

		for (const entry of entries) {
			if (entry.name.startsWith('.')) {
				continue;
			}

			const absEntry = path.join(absDir, entry.name);
			const relEntry = relDir === '' ? entry.name : `${relDir}/${entry.name}`;

			let isDir = entry.isDirectory();
			let isFile = entry.isFile();
			if (entry.isSymbolicLink()) {
				try {
					const stat = fs.statSync(absEntry);
					isDir = stat.isDirectory();
					isFile = stat.isFile();
				} catch {
					continue;
				}
			}

			if (isDir) {
				walk(absEntry, relEntry);
				continue;
			}

			const isTsx = entry.name.endsWith('.tsx');
			const isMdx = entry.name.endsWith('.mdx');
			if (!isFile || (!isTsx && !isMdx)) {
				continue;
			}

			if (entry.name === 'layout.tsx') {
				scanned.layout = { relFile: relEntry, absFile: absEntry, prefixPath: urlPath };
				continue;
			}

			if (entry.name === 'layout!.tsx') {
				scanned.layoutReset = { relFile: relEntry, absFile: absEntry, prefixPath: urlPath };
				continue;
			}

			const namedLayoutMatch = LAYOUT_NAMED_RE.exec(entry.name);
			if (namedLayoutMatch !== null) {
				const layoutName = namedLayoutMatch[1];
				if (layoutName !== undefined) {
					scanned.namedLayouts.set(layoutName, { relFile: relEntry, absFile: absEntry, prefixPath: urlPath });
				}
				continue;
			}

			if (entry.name === 'index.tsx' || entry.name === 'index.mdx') {
				pages.push({ relDir, relFile: relEntry, absFile: absEntry, urlPath, collisionKey, layoutName: null, notFound: false });
				continue;
			}

			const namedIndexMatch = INDEX_NAMED_RE.exec(entry.name);
			if (namedIndexMatch !== null) {
				const layoutName = namedIndexMatch[1];
				if (layoutName !== undefined) {
					pages.push({ relDir, relFile: relEntry, absFile: absEntry, urlPath, collisionKey, layoutName, notFound: false });
				}
				continue;
			}

			if (entry.name === '404.tsx' || entry.name === '404.mdx') {
				pages.push({ relDir, relFile: relEntry, absFile: absEntry, urlPath, collisionKey, layoutName: null, notFound: true });
			}
		}

		if (scanned.layout !== undefined && scanned.layoutReset !== undefined) {
			throw new Error(`Ambiguous layout files in "${relDir || '.'}": cannot define both "layout.tsx" and "layout!.tsx"`);
		}
	}

	walk(absRoutesDir, '');
	return { dirs, pages };
}

function resolveDefaultLayoutChain(dirs: Map<string, ScannedDir>, relDir: string): LayoutFile[] {
	const chain: LayoutFile[] = [];
	let cursor: string | null = relDir;
	while (cursor !== null) {
		const dir = dirs.get(cursor);
		if (dir !== undefined) {
			if (dir.layoutReset !== undefined) {
				chain.push(dir.layoutReset);
				break;
			}
			if (dir.layout !== undefined) {
				chain.push(dir.layout);
			}
		}
		cursor = parentRelDir(cursor);
	}
	chain.reverse();
	return chain;
}

function resolveNamedLayoutChain(dirs: Map<string, ScannedDir>, relDir: string, layoutName: string, relFile: string): LayoutFile[] {
	let cursor: string | null = relDir;
	while (cursor !== null) {
		const dir = dirs.get(cursor);
		const found = dir?.namedLayouts.get(layoutName);
		if (found !== undefined) {
			return [found];
		}
		cursor = parentRelDir(cursor);
	}
	throw new Error(`Route "${relFile}" references named layout "@${layoutName}", but no "layout-${layoutName}.tsx" was found in "${relDir || '.'}" or any ancestor directory`);
}

function resolveEntries(dirs: Map<string, ScannedDir>, pages: readonly DiscoveredPage[]): ResolvedRouteEntry[] {
	const pageCollisions = new Map<string, DiscoveredPage>();
	const notFoundCollisions = new Map<string, DiscoveredPage>();
	const resolved: ResolvedRouteEntry[] = [];

	for (const page of pages) {
		const dir = dirs.get(page.relDir);
		if (dir?.hasCatchAllAfterSegmentError !== null && dir?.hasCatchAllAfterSegmentError !== undefined) {
			throw new Error(`Invalid route "${page.relFile}": ${dir.hasCatchAllAfterSegmentError}`);
		}

		const collisionMap = page.notFound ? notFoundCollisions : pageCollisions;
		const existing = collisionMap.get(page.collisionKey);
		if (existing !== undefined) {
			const kind = page.notFound ? '404 route' : 'route';
			throw new Error(`Duplicate ${kind} for path "${page.urlPath}": "${existing.relFile}" collides with "${page.relFile}"`);
		}
		collisionMap.set(page.collisionKey, page);

		const layouts = page.layoutName !== null ? resolveNamedLayoutChain(dirs, page.relDir, page.layoutName, page.relFile) : resolveDefaultLayoutChain(dirs, page.relDir);

		resolved.push({ id: page.notFound ? `404:${page.relFile}` : `page:${page.relFile}`, path: page.urlPath, absFile: page.absFile, notFound: page.notFound, layouts });
	}

	resolved.sort((a, b) => {
		if (a.notFound !== b.notFound) {
			return a.notFound ? 1 : -1;
		}
		return a.id.localeCompare(b.id);
	});

	return resolved;
}

function quoteSingle(value: string): string {
	return `'${value.replace(/\\/g, '\\\\').replace(/'/g, "\\'")}'`;
}

function generateOutputs(entries: readonly ResolvedRouteEntry[], virtualId: string, includeChunkMap: boolean): GeneratedRoutesOutput {
	const uniqueLayouts = new Map<string, LayoutFile>();
	for (const entry of entries) {
		for (const layout of entry.layouts) {
			if (!uniqueLayouts.has(layout.absFile)) {
				uniqueLayouts.set(layout.absFile, layout);
			}
		}
	}

	const sortedLayouts = Array.from(uniqueLayouts.values()).sort((a, b) => a.relFile.localeCompare(b.relFile));
	const layoutVarNames = new Map<string, string>();
	const lines: string[] = [];

	if (includeChunkMap) {
		lines.push(`const __kelvaRouteChunks = JSON.parse(${JSON.stringify(ROUTE_CHUNKS_PLACEHOLDER)});`);
		lines.push('');
	}

	for (let i = 0; i < sortedLayouts.length; i += 1) {
		const layout = sortedLayouts[i];
		if (layout === undefined) {
			continue;
		}
		const varName = `layout_${i}`;
		const layoutId = `layout:${layout.relFile}`;
		layoutVarNames.set(layout.absFile, varName);
		const layoutFields = [`id: ${JSON.stringify(layoutId)}`, `path: ${JSON.stringify(layout.prefixPath)}`, `load: () => import(${JSON.stringify(toPosixPath(layout.absFile))})`];
		if (includeChunkMap) {
			layoutFields.push(`chunks: __kelvaRouteChunks[${JSON.stringify(layoutId)}]`);
		}
		lines.push(`const ${varName} = { ${layoutFields.join(', ')} };`);
	}

	if (sortedLayouts.length > 0) {
		lines.push('');
	}

	lines.push('export const routes = [');
	for (const entry of entries) {
		const fields: string[] = [`id: ${JSON.stringify(entry.id)}`, `path: ${JSON.stringify(entry.path)}`];
		if (entry.notFound) {
			fields.push('notFound: true');
		}
		if (entry.layouts.length > 0) {
			const refs = entry.layouts.map((layout) => layoutVarNames.get(layout.absFile)).filter((name): name is string => name !== undefined);
			fields.push(`layouts: [${refs.join(', ')}]`);
		}
		fields.push(`load: () => import(${JSON.stringify(toPosixPath(entry.absFile))})`);
		if (includeChunkMap) {
			fields.push(`chunks: __kelvaRouteChunks[${JSON.stringify(entry.id)}]`);
		}
		lines.push(`\t{ ${fields.join(', ')} },`);
	}
	lines.push('];');
	lines.push('');

	const pagePaths = Array.from(new Set(entries.filter((entry) => !entry.notFound).map((entry) => entry.path))).sort((a, b) => a.localeCompare(b));
	const routePathType = pagePaths.length === 0 ? 'never' : pagePaths.map((routePath) => quoteSingle(routePath)).join(' | ');

	const dtsLines = [
		`declare module ${quoteSingle(virtualId)} {`,
		"\timport type { AnyRouteDefinition } from '@kelva/router';",
		'',
		`\texport type RoutePath = ${routePathType};`,
		'\texport const routes: readonly AnyRouteDefinition[];',
		'}',
		'',
	];

	return { code: lines.join('\n'), dts: dtsLines.join('\n') };
}

function normalizeModulePath(id: string): string {
	const queryIdx = id.indexOf('?');
	const clean = queryIdx === -1 ? id : id.slice(0, queryIdx);
	return toPosixPath(clean);
}

function collectTransitiveChunkUrls(rootFileName: string, bundle: Record<string, RouteBundleItem>, basePrefix: string): string[] {
	const urls: string[] = [];
	const seen = new Set<string>();
	const addUrl = (file: string): void => {
		const url = `${basePrefix}${file}`;
		if (!seen.has(url)) {
			seen.add(url);
			urls.push(url);
		}
	};
	for (const file of [rootFileName, ...collectTransitiveImports(rootFileName, bundle)]) {
		addUrl(file);
		const item = bundle[file];
		if (item?.type === 'chunk' && item.viteMetadata?.importedCss !== undefined) {
			for (const cssFile of item.viteMetadata.importedCss) {
				addUrl(cssFile);
			}
		}
	}
	return urls;
}

function buildRootPreloadScript(urls: readonly string[], basePrefix: string): string {
	const rootPaths = new Set<string>([basePrefix, `${basePrefix}index.html`]);
	if (basePrefix.length > 1 && basePrefix.endsWith('/')) {
		rootPaths.add(basePrefix.slice(0, -1));
	}
	const pathsJson = JSON.stringify(Array.from(rootPaths)).replace(/<\//g, '<\\/');
	const urlsJson = JSON.stringify(urls).replace(/<\//g, '<\\/');
	return `\t<script>(function(p){if(${pathsJson}.indexOf(p)<0)return;var h=document.head;for(var u of ${urlsJson}){var l=document.createElement("link");if(u.endsWith(".css")){l.rel="preload";l.as="style"}else{l.rel="modulepreload"}l.crossOrigin="";l.href=u;h.appendChild(l)}})(location.pathname)</script>`;
}

function writeFileIfChanged(filePath: string, content: string): void {
	if (fs.existsSync(filePath)) {
		const existing = fs.readFileSync(filePath, 'utf8');
		if (existing === content) {
			return;
		}
	}
	fs.mkdirSync(path.dirname(filePath), { recursive: true });
	fs.writeFileSync(filePath, content, 'utf8');
}

function resolveRoutesDir(routesDir: string | undefined, root: string | null): string {
	const base = root ?? process.cwd();
	if (routesDir !== undefined) {
		return path.isAbsolute(routesDir) ? routesDir : path.resolve(base, routesDir);
	}
	const primary = path.resolve(base, DEFAULT_ROUTES_DIR);
	if (fs.existsSync(primary)) {
		return primary;
	}
	const fallback = path.resolve(base, FALLBACK_ROUTES_DIR);
	if (fs.existsSync(fallback)) {
		return fallback;
	}
	return primary;
}

export function kelvaRoutes(options: KelvaRoutesOptions = {}): Plugin {
	const routesDirOption = options.routesDir;
	const dtsOption = options.dts ?? false;
	const virtualId = options.virtualId ?? DEFAULT_VIRTUAL_ID;
	const resolvedVirtualId = `\0${virtualId}`;

	let viteRoot: string | null = null;
	let viteBase = '/';
	let isBuild = false;
	let cachedCode: string | null = null;
	let cachedEntries: ResolvedRouteEntry[] = [];
	let hadError = false;

	function generate(): string {
		const absRoutesDir = resolveRoutesDir(routesDirOption, viteRoot);
		const { dirs, pages } = scanRoutesDirectory(absRoutesDir);
		const entries = resolveEntries(dirs, pages);
		const output = generateOutputs(entries, virtualId, isBuild);

		if (dtsOption !== false) {
			const dtsPath = path.isAbsolute(dtsOption) ? dtsOption : path.resolve(viteRoot ?? process.cwd(), dtsOption);
			writeFileIfChanged(dtsPath, output.dts);
		}

		cachedEntries = entries;
		cachedCode = output.code;
		return output.code;
	}

	return {
		name: 'kelva-routes',
		configResolved(config): void {
			viteRoot = config.root;
			viteBase = config.base;
			isBuild = config.command === 'build';
		},
		configureServer(server): void {
			const dir = resolveRoutesDir(routesDirOption, viteRoot);
			server.watcher.add(dir);

			const handleRouteEvent = (filePath: string): void => {
				if (!isPathInsideDir(filePath, dir)) {
					return;
				}
				const prevCode = cachedCode;
				let changed = false;
				try {
					const nextCode = generate();
					changed = hadError || (prevCode !== null && nextCode !== prevCode);
					hadError = false;
				} catch {
					cachedCode = null;
					hadError = true;
					changed = true;
				}
				if (!changed) {
					return;
				}
				const mod = server.moduleGraph.getModuleById(resolvedVirtualId);
				if (mod !== undefined) {
					server.moduleGraph.invalidateModule(mod);
				}
				server.ws.send({ type: 'full-reload' });
			};

			server.watcher.on('add', handleRouteEvent);
			server.watcher.on('unlink', handleRouteEvent);
		},
		buildStart(): void {
			generate();
		},
		resolveId(source): string | null {
			return source === virtualId ? resolvedVirtualId : null;
		},
		load(id): string | null {
			if (id !== resolvedVirtualId) {
				return null;
			}
			return cachedCode ?? generate();
		},
		generateBundle: {
			order: 'post',
			handler(_outputOptions, rawBundle): void {
				if (!isBuild) {
					return;
				}

				const bundle = rawBundle as unknown as Record<string, RouteBundleItem>;
				if (cachedEntries.length > 0) {
					const basePrefix = viteBase.endsWith('/') ? viteBase : `${viteBase}/`;
					const facadeToChunk = new Map<string, string>();
					const moduleToChunk = new Map<string, string>();

					for (const item of Object.values(bundle)) {
						if (item.type !== 'chunk') {
							continue;
						}
						if (typeof item.facadeModuleId === 'string' && item.facadeModuleId.length > 0) {
							facadeToChunk.set(normalizeModulePath(item.facadeModuleId), item.fileName);
						}
						if (item.modules !== undefined) {
							for (const modId of Object.keys(item.modules)) {
								const norm = normalizeModulePath(modId);
								if (!moduleToChunk.has(norm)) {
									moduleToChunk.set(norm, item.fileName);
								}
							}
						}
					}

					const resolveFileChunks = (absFile: string): string[] => {
						const norm = toPosixPath(absFile);
						const chunkFile = facadeToChunk.get(norm) ?? moduleToChunk.get(norm);
						if (chunkFile === undefined) {
							return [];
						}
						return collectTransitiveChunkUrls(chunkFile, bundle, basePrefix);
					};

					const routeChunkMap: Record<string, string[]> = {};
					for (const entry of cachedEntries) {
						for (const layout of entry.layouts) {
							const layoutId = `layout:${layout.relFile}`;
							if (!(layoutId in routeChunkMap)) {
								const urls = resolveFileChunks(layout.absFile);
								if (urls.length > 0) {
									routeChunkMap[layoutId] = urls;
								}
							}
						}
						const pageUrls = resolveFileChunks(entry.absFile);
						if (pageUrls.length > 0) {
							routeChunkMap[entry.id] = pageUrls;
						}
					}

					const serializedMap = JSON.stringify(JSON.stringify(routeChunkMap));
					for (const item of Object.values(bundle)) {
						if (item.type === 'chunk' && item.code.includes('__kv_rc__')) {
							item.code = item.code.replace(ROUTE_CHUNKS_PLACEHOLDER_RE, () => serializedMap);
						}
					}

					const rootRoute = cachedEntries.find((entry) => !entry.notFound && entry.path === '/');
					if (rootRoute !== undefined) {
						const initialUrls: string[] = [];
						const seen = new Set<string>();
						const addUrls = (urls: readonly string[] | undefined): void => {
							if (urls === undefined) {
								return;
							}
							for (const url of urls) {
								if (!seen.has(url)) {
									seen.add(url);
									initialUrls.push(url);
								}
							}
						};
						for (const layout of rootRoute.layouts) {
							addUrls(routeChunkMap[`layout:${layout.relFile}`]);
						}
						addUrls(routeChunkMap[rootRoute.id]);

						if (initialUrls.length > 0) {
							const rootHtml: RouteBundleItem | undefined = bundle['index.html'];
							if (rootHtml?.type === 'asset' && typeof rootHtml.source === 'string' && HEAD_CLOSE_RE.test(rootHtml.source)) {
								const html = rootHtml.source;
								const pendingUrls = initialUrls.filter((url) => !html.includes(`href="${url}"`) && !html.includes(`href='${url}'`));
								if (pendingUrls.length > 0) {
									const scriptTag = buildRootPreloadScript(pendingUrls, basePrefix);
									rootHtml.source = html.replace(HEAD_CLOSE_RE, (match) => `${scriptTag}\n${match}`);
								}
							}
						}
					}
				}

				emitPrecompressedAssets((file) => this.emitFile(file), collectCompressibleOutputs(bundle), bundle);
			},
		},
	};
}
