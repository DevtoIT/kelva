import type { Plugin, UserConfig } from 'vite';

import * as fs from 'node:fs';
import * as path from 'node:path';
import { parseAst } from 'rolldown/parseAst';

import type { AstNode } from './ast';
import type { CompressibleBundleItem, RollupInputOption } from './utils';

import { isAstNode, unwrapExpression } from './ast';
import { parseMdxFrontmatter } from './mdx';
import { collectCompressibleOutputs, emitPrecompressedAssets, escapeHtmlAttr, escapeHtmlText, isPathInsideDir, mergeUserInputs, toPosixPath } from './utils';

export interface KelvaMpaOptions {
	readonly pagesDir?: string;
	readonly mountSelector?: string;
	readonly template?: string;
}

interface DiscoveredMpaPage {
	readonly key: string;
	readonly relDir: string;
	readonly relFile: string;
	readonly absFile: string;
	readonly absHtmlPath: string;
	readonly urlPath: string;
	readonly isMdx: boolean;
	readonly hasCustomHtml: boolean;
}

interface MpaPageHead {
	readonly title?: string;
	readonly description?: string;
}

const DEFAULT_PRIMARY_PAGES_DIR = 'src/pages';
const DEFAULT_FALLBACK_PAGES_DIR = 'pages';
const DEFAULT_MOUNT_SELECTOR = '#app';
const DEFAULT_TEMPLATE = 'index.html';
const VIRTUAL_ENTRY_PREFIX = 'virtual:kelva/mpa-entry/';
const RESOLVED_ENTRY_PREFIX = `\0${VIRTUAL_ENTRY_PREFIX}`;

const TITLE_TAG_RE = /<title\b[^>]*>[\s\S]*?<\/title>/i;
const META_TAG_RE = /<meta\b[^>]*>/gi;
const META_DESCRIPTION_NAME_RE = /\bname\s*=\s*(?:"description"|'description'|description(?=[\s/>]))/i;
const HEAD_CLOSE_RE = /<\/head>/i;
const BODY_CLOSE_RE = /<\/body>/i;
const LINK_HREF_RE = /(<link\b[^>]*?\bhref\s*=\s*)(?:"([^"]*)"|'([^']*)')/gi;
const SCRIPT_SRC_RE = /(<script\b[^>]*?\bsrc\s*=\s*)(?:"([^"]*)"|'([^']*)')/gi;
const EXTERNAL_OR_SPECIAL_URL_RE = /^(?:\/|#|\/\/|[a-z][a-z0-9+.-]*:)/i;

function resolveRealRoot(root: string): string {
	const abs = path.resolve(root);
	try {
		return fs.realpathSync(abs);
	} catch {
		return abs;
	}
}

function resolvePagesDir(pagesDir: string | undefined, root: string): string {
	if (pagesDir !== undefined) {
		return path.isAbsolute(pagesDir) ? pagesDir : path.resolve(root, pagesDir);
	}
	const primary = path.resolve(root, DEFAULT_PRIMARY_PAGES_DIR);
	if (fs.existsSync(primary)) {
		return primary;
	}
	const fallback = path.resolve(root, DEFAULT_FALLBACK_PAGES_DIR);
	if (fs.existsSync(fallback)) {
		return fallback;
	}
	return primary;
}

function resolveTemplatePath(template: string, root: string): string {
	return path.isAbsolute(template) ? template : path.resolve(root, template);
}

function scanMpaPages(absPagesDir: string, viteRoot: string, explicitPagesDir: boolean): DiscoveredMpaPage[] {
	if (!fs.existsSync(absPagesDir)) {
		if (explicitPagesDir) {
			throw new Error(`Kelva MPA pages directory not found: ${absPagesDir}`);
		}
		const primary = path.resolve(viteRoot, DEFAULT_PRIMARY_PAGES_DIR);
		const fallback = path.resolve(viteRoot, DEFAULT_FALLBACK_PAGES_DIR);
		throw new Error(`Kelva MPA pages directory not found (checked "${primary}" and "${fallback}"). Pass "pages: false" to manage HTML entries manually.`);
	}

	const pages: DiscoveredMpaPage[] = [];

	function walk(absDir: string, relDir: string): void {
		const entries = fs.readdirSync(absDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
		let foundPage: { readonly relFile: string; readonly absFile: string; readonly isMdx: boolean } | null = null;

		for (const entry of entries) {
			if (entry.name.startsWith('.')) {
				continue;
			}

			const absEntry = path.join(absDir, entry.name);
			const relEntry = relDir === '' ? entry.name : `${relDir}/${entry.name}`;

			if (entry.isDirectory()) {
				walk(absEntry, relEntry);
				continue;
			}

			if (!entry.isFile() || (entry.name !== 'index.tsx' && entry.name !== 'index.mdx')) {
				continue;
			}

			if (foundPage !== null) {
				throw new Error(`Duplicate MPA page in "${relDir || '.'}": "${foundPage.relFile}" collides with "${relEntry}"`);
			}

			foundPage = { relFile: relEntry, absFile: absEntry, isMdx: entry.name.endsWith('.mdx') };
		}

		if (foundPage !== null) {
			const key = relDir === '' ? 'index' : `${relDir}/index`;
			const relHtml = relDir === '' ? 'index.html' : `${relDir}/index.html`;
			const absHtmlPath = toPosixPath(path.resolve(viteRoot, relHtml));
			const urlPath = relDir === '' ? '/' : `/${relDir}`;
			const hasCustomHtml = relDir !== '' && fs.existsSync(absHtmlPath);
			pages.push({ key, relDir, relFile: foundPage.relFile, absFile: foundPage.absFile, absHtmlPath, urlPath, isMdx: foundPage.isMdx, hasCustomHtml });
		}
	}

	walk(absPagesDir, '');
	pages.sort((a, b) => a.key.localeCompare(b.key));
	return pages;
}

function readStaticString(node: AstNode): string | undefined {
	const expr = unwrapExpression(node);
	if (expr.type === 'Literal' && typeof expr.value === 'string') {
		return expr.value;
	}
	if (expr.type === 'TemplateLiteral' && Array.isArray(expr.expressions) && expr.expressions.length === 0 && Array.isArray(expr.quasis) && expr.quasis.length === 1) {
		const quasi = expr.quasis[0];
		if (isAstNode(quasi) && typeof quasi.value === 'object' && quasi.value !== null) {
			const val = quasi.value as { cooked?: unknown; raw?: unknown };
			if (typeof val.cooked === 'string') {
				return val.cooked;
			}
			if (typeof val.raw === 'string') {
				return val.raw;
			}
		}
	}
	return undefined;
}

function getObjectPropertyKey(prop: AstNode): string | null {
	if (prop.computed === true || !isAstNode(prop.key)) {
		return null;
	}
	if (prop.key.type === 'Identifier' && typeof prop.key.name === 'string') {
		return prop.key.name;
	}
	if (prop.key.type === 'Literal' && typeof prop.key.value === 'string') {
		return prop.key.value;
	}
	return null;
}

function extractTsxHead(source: string): MpaPageHead {
	if (!source.includes('head')) {
		return {};
	}

	let program: AstNode;
	try {
		program = parseAst(source, { lang: 'tsx' }) as unknown as AstNode;
	} catch {
		return {};
	}

	if (!Array.isArray(program.body)) {
		return {};
	}

	for (const stmt of program.body) {
		if (!isAstNode(stmt) || stmt.type !== 'ExportNamedDeclaration' || !isAstNode(stmt.declaration) || stmt.declaration.type !== 'VariableDeclaration') {
			continue;
		}
		const declarations = stmt.declaration.declarations;
		if (!Array.isArray(declarations)) {
			continue;
		}
		for (const decl of declarations) {
			if (!isAstNode(decl) || !isAstNode(decl.id) || decl.id.type !== 'Identifier' || decl.id.name !== 'head' || !isAstNode(decl.init)) {
				continue;
			}
			const init = unwrapExpression(decl.init);
			if (init.type !== 'ObjectExpression' || !Array.isArray(init.properties)) {
				return {};
			}
			let title: string | undefined;
			let description: string | undefined;
			for (const prop of init.properties) {
				if (!isAstNode(prop) || (prop.type !== 'Property' && prop.type !== 'ObjectProperty') || !isAstNode(prop.value)) {
					continue;
				}
				const key = getObjectPropertyKey(prop);
				if (key === 'title') {
					title = readStaticString(prop.value);
				} else if (key === 'description') {
					description = readStaticString(prop.value);
				}
			}
			return { title, description };
		}
	}

	return {};
}

function extractPageHead(page: DiscoveredMpaPage): MpaPageHead {
	const source = fs.readFileSync(page.absFile, 'utf8');
	if (page.isMdx) {
		const { meta } = parseMdxFrontmatter(source);
		if (meta === null) {
			return {};
		}
		const title = typeof meta.title === 'string' && meta.title.length > 0 ? meta.title : undefined;
		const description = typeof meta.description === 'string' && meta.description.length > 0 ? meta.description : undefined;
		return { title, description };
	}
	return extractTsxHead(source);
}

function rewriteRelativeTemplateUrls(html: string, templateDir: string, viteRoot: string): string {
	const rewriteAttr = (match: string, prefix: string, doubleQuoted: string | undefined, singleQuoted: string | undefined): string => {
		const rawUrl = doubleQuoted ?? singleQuoted;
		if (rawUrl === undefined || rawUrl.length === 0 || EXTERNAL_OR_SPECIAL_URL_RE.test(rawUrl)) {
			return match;
		}
		const resolved = path.resolve(templateDir, rawUrl);
		if (!isPathInsideDir(resolved, viteRoot)) {
			return match;
		}
		const rootRel = `/${toPosixPath(path.relative(viteRoot, resolved))}`;
		const quote = doubleQuoted !== undefined ? '"' : "'";
		return `${prefix}${quote}${rootRel}${quote}`;
	};
	return html.replace(LINK_HREF_RE, rewriteAttr).replace(SCRIPT_SRC_RE, rewriteAttr);
}

function insertIntoHead(html: string, tag: string): string {
	if (HEAD_CLOSE_RE.test(html)) {
		return html.replace(HEAD_CLOSE_RE, (match) => `\t${tag}\n${match}`);
	}
	return `${tag}\n${html}`;
}

function applyPageHead(html: string, head: MpaPageHead): string {
	let output = html;

	if (head.title !== undefined) {
		const titleTag = `<title>${escapeHtmlText(head.title)}</title>`;
		if (TITLE_TAG_RE.test(output)) {
			output = output.replace(TITLE_TAG_RE, () => titleTag);
		} else {
			output = insertIntoHead(output, titleTag);
		}
	}

	if (head.description !== undefined) {
		const descTag = `<meta name="description" content="${escapeHtmlAttr(head.description)}" />`;
		let replaced = false;
		output = output.replace(META_TAG_RE, (tag) => {
			if (!replaced && META_DESCRIPTION_NAME_RE.test(tag)) {
				replaced = true;
				return descTag;
			}
			return tag;
		});
		if (!replaced) {
			output = insertIntoHead(output, descTag);
		}
	}

	return output;
}

function injectMountScript(html: string, scriptSrc: string): string {
	const scriptTag = `<script type="module" src="${escapeHtmlAttr(scriptSrc)}"></script>`;
	if (BODY_CLOSE_RE.test(html)) {
		return html.replace(BODY_CLOSE_RE, (match) => `\t${scriptTag}\n${match}`);
	}
	return `${html}\n${scriptTag}\n`;
}

function synthesizeHtml(page: DiscoveredMpaPage, absTemplatePath: string, viteRoot: string, scriptSrc: string): string {
	if (!fs.existsSync(absTemplatePath)) {
		throw new Error(`Kelva MPA HTML template not found: ${absTemplatePath}`);
	}
	let html = fs.readFileSync(absTemplatePath, 'utf8');
	const templateDir = path.dirname(absTemplatePath);
	if (page.relDir !== '' || path.resolve(templateDir) !== path.resolve(viteRoot)) {
		html = rewriteRelativeTemplateUrls(html, templateDir, viteRoot);
	}
	const head = extractPageHead(page);
	html = applyPageHead(html, head);
	return injectMountScript(html, scriptSrc);
}

function generateVirtualEntryCode(page: DiscoveredMpaPage, mountSelector: string): string {
	return ["import { mount } from '@kelva/core';", `import Page from ${JSON.stringify(toPosixPath(page.absFile))};`, '', `mount(Page, ${JSON.stringify(mountSelector)});`, ''].join(
		'\n',
	);
}

function buildInputMap(pages: readonly DiscoveredMpaPage[]): Record<string, string> {
	const input: Record<string, string> = {};
	for (const page of pages) {
		let name = page.relDir === '' ? 'index' : page.relDir.replace(/\//g, '-');
		while (name in input) {
			name = `${name}-page`;
		}
		input[name] = page.absHtmlPath;
	}
	return input;
}

function parseDevRelDir(rawUrl: string, viteBase: string): string | null {
	const queryIdx = rawUrl.indexOf('?');
	const hashIdx = rawUrl.indexOf('#');
	let endIdx = rawUrl.length;
	if (queryIdx !== -1 && queryIdx < endIdx) {
		endIdx = queryIdx;
	}
	if (hashIdx !== -1 && hashIdx < endIdx) {
		endIdx = hashIdx;
	}

	let pathname: string;
	try {
		pathname = decodeURIComponent(rawUrl.slice(0, endIdx));
	} catch {
		return null;
	}

	if (viteBase !== '/') {
		const normalizedBase = viteBase.endsWith('/') ? viteBase : `${viteBase}/`;
		const baseWithoutTrailingSlash = normalizedBase.slice(0, -1);
		if (pathname === baseWithoutTrailingSlash) {
			pathname = '/';
		} else if (pathname.startsWith(normalizedBase)) {
			pathname = `/${pathname.slice(normalizedBase.length)}`;
		} else {
			return null;
		}
	}

	const trimmed = pathname.startsWith('/') ? pathname.slice(1) : pathname;
	if (trimmed === '' || trimmed === 'index.html') {
		return '';
	}
	if (trimmed.endsWith('/index.html')) {
		return trimmed.slice(0, -'/index.html'.length);
	}
	if (trimmed.endsWith('/')) {
		return trimmed.slice(0, -1);
	}
	return trimmed;
}

function pagesSignature(pages: readonly DiscoveredMpaPage[]): string {
	return pages.map((page) => `${page.key}:${page.relFile}:${page.hasCustomHtml ? '1' : '0'}`).join('\n');
}

export function kelvaMpa(options: KelvaMpaOptions = {}): Plugin {
	const mountSelector = options.mountSelector ?? DEFAULT_MOUNT_SELECTOR;
	const templateOption = options.template ?? DEFAULT_TEMPLATE;
	const explicitPagesDir = options.pagesDir !== undefined;

	let viteRoot = resolveRealRoot(process.cwd());
	let viteBase = '/';
	let isBuild = false;
	let discoveredPages: DiscoveredMpaPage[] = [];
	let pagesByKey = new Map<string, DiscoveredMpaPage>();
	let pagesByRelDir = new Map<string, DiscoveredMpaPage>();
	let synthesizedHtmlById = new Map<string, DiscoveredMpaPage>();
	let cachedSignature: string | null = null;
	let hadError = false;

	function refreshPages(): DiscoveredMpaPage[] {
		const absPagesDir = resolvePagesDir(options.pagesDir, viteRoot);
		const pages = scanMpaPages(absPagesDir, viteRoot, explicitPagesDir);
		discoveredPages = pages;
		pagesByKey = new Map();
		pagesByRelDir = new Map();
		synthesizedHtmlById = new Map();
		for (const page of pages) {
			pagesByKey.set(page.key, page);
			pagesByRelDir.set(page.relDir, page);
			if (!page.hasCustomHtml) {
				synthesizedHtmlById.set(page.absHtmlPath, page);
			}
		}
		cachedSignature = pagesSignature(pages);
		return pages;
	}

	return {
		name: 'kelva-mpa',
		enforce: 'pre',
		config(userConfig: UserConfig, env): UserConfig | undefined {
			viteRoot = resolveRealRoot(userConfig.root !== undefined && userConfig.root.length > 0 ? userConfig.root : process.cwd());
			isBuild = env.command === 'build';
			if (!isBuild) {
				return undefined;
			}

			const pages = refreshPages();
			if (pages.length === 0) {
				return undefined;
			}
			const mpaInput = buildInputMap(pages);
			const existingBuild = userConfig.build as (UserConfig['build'] & { rolldownOptions?: { input?: RollupInputOption } }) | undefined;
			const mergedInput = mergeUserInputs(existingBuild?.rolldownOptions?.input, mpaInput, false);

			return { build: { rolldownOptions: { input: mergedInput } } as UserConfig['build'] };
		},
		configResolved(config): void {
			viteRoot = resolveRealRoot(config.root);
			viteBase = config.base;
			isBuild = config.command === 'build';
		},
		buildStart(): void {
			const pages = refreshPages();
			if (isBuild) {
				this.addWatchFile(resolveTemplatePath(templateOption, viteRoot));
				for (const page of pages) {
					this.addWatchFile(page.absFile);
				}
			}
		},
		configureServer(server): void {
			const absPagesDir = resolvePagesDir(options.pagesDir, viteRoot);
			const absTemplatePath = resolveTemplatePath(templateOption, viteRoot);
			server.watcher.add(absPagesDir);
			if (templateOption !== DEFAULT_TEMPLATE) {
				server.watcher.add(absTemplatePath);
			}

			try {
				refreshPages();
				hadError = false;
			} catch {
				hadError = true;
			}

			const handlePageEvent = (filePath: string): void => {
				if (!isPathInsideDir(filePath, absPagesDir)) {
					return;
				}
				const prevSig = cachedSignature;
				const prevKeys = new Set(pagesByKey.keys());
				let changed = false;
				try {
					refreshPages();
					changed = hadError || (prevSig !== null && cachedSignature !== prevSig);
					hadError = false;
				} catch {
					cachedSignature = null;
					hadError = true;
					changed = true;
				}
				if (!changed) {
					return;
				}
				const allKeys = new Set([...prevKeys, ...pagesByKey.keys()]);
				for (const key of allKeys) {
					const mod = server.moduleGraph.getModuleById(`${RESOLVED_ENTRY_PREFIX}${key}`);
					if (mod !== undefined) {
						server.moduleGraph.invalidateModule(mod);
					}
				}
				server.ws.send({ type: 'full-reload' });
			};

			server.watcher.on('add', handlePageEvent);
			server.watcher.on('unlink', handlePageEvent);

			if (templateOption !== DEFAULT_TEMPLATE) {
				server.watcher.on('change', (filePath: string) => {
					if (path.resolve(filePath) === path.resolve(absTemplatePath)) {
						server.ws.send({ type: 'full-reload' });
					}
				});
			}

			server.middlewares.use(async (req, res, next) => {
				if ((req.method !== 'GET' && req.method !== 'HEAD') || req.url === undefined) {
					next();
					return;
				}

				const relDir = parseDevRelDir(req.url, viteBase);
				if (relDir === null) {
					next();
					return;
				}

				try {
					if (hadError || discoveredPages.length === 0) {
						refreshPages();
						hadError = false;
					}
					const page = pagesByRelDir.get(relDir);
					if (page === undefined) {
						next();
						return;
					}
					if (page.relDir !== '' && fs.existsSync(page.absHtmlPath)) {
						next();
						return;
					}

					const basePrefix = viteBase.endsWith('/') ? viteBase.slice(0, -1) : viteBase;
					const scriptSrc = `${basePrefix}/@id/__x00__${VIRTUAL_ENTRY_PREFIX}${page.key}`;
					const html = synthesizeHtml(page, absTemplatePath, viteRoot, scriptSrc);
					const transformed = await server.transformIndexHtml(req.url, html, req.originalUrl);
					res.statusCode = 200;
					res.setHeader('Content-Type', 'text/html; charset=utf-8');
					res.end(req.method === 'HEAD' ? undefined : transformed);
				} catch (err) {
					next(err);
				}
			});
		},
		resolveId(source): string | null {
			if (source.startsWith(VIRTUAL_ENTRY_PREFIX)) {
				return `\0${source}`;
			}
			if (isBuild && source.endsWith('.html')) {
				const normalized = path.isAbsolute(source) ? toPosixPath(path.resolve(source)) : toPosixPath(path.resolve(viteRoot, source));
				if (synthesizedHtmlById.has(normalized)) {
					return normalized;
				}
			}
			return null;
		},
		load(id): string | null {
			if (id.startsWith(RESOLVED_ENTRY_PREFIX)) {
				const key = id.slice(RESOLVED_ENTRY_PREFIX.length);
				let page = pagesByKey.get(key);
				if (page === undefined) {
					refreshPages();
					page = pagesByKey.get(key);
				}
				if (page === undefined) {
					return null;
				}
				return generateVirtualEntryCode(page, mountSelector);
			}
			if (isBuild && id.endsWith('.html')) {
				const normalized = toPosixPath(id);
				const page = synthesizedHtmlById.get(normalized);
				if (page !== undefined) {
					const absTemplatePath = resolveTemplatePath(templateOption, viteRoot);
					return synthesizeHtml(page, absTemplatePath, viteRoot, `${VIRTUAL_ENTRY_PREFIX}${page.key}`);
				}
			}
			return null;
		},
		generateBundle: {
			order: 'post',
			handler(_outputOptions, rawBundle): void {
				if (!isBuild) {
					return;
				}
				const bundle = rawBundle as unknown as Record<string, CompressibleBundleItem>;
				emitPrecompressedAssets((file) => this.emitFile(file), collectCompressibleOutputs(bundle), bundle);
			},
		},
	};
}
