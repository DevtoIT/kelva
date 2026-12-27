export type PrefetchPriority = 0 | 1 | 2 | 3;

export interface PrefetchManifest {
	readonly buildHash?: number;
	readonly chunkBase?: string;
	readonly prefetchWorker?: string;
	readonly chunks?: Readonly<Record<string, string>>;
	readonly deps?: Readonly<Record<string, readonly string[]>>;
	readonly routes?: Readonly<Record<string, readonly string[]>>;
}

export type WorkerInMessage =
	| { readonly type: 'init'; readonly chunkBase: string; readonly buildHash?: number; readonly manifestUrl?: string; readonly manifest?: PrefetchManifest }
	| { readonly type: 'enqueue'; readonly symbols?: readonly string[]; readonly routes?: readonly string[]; readonly priority: PrefetchPriority }
	| { readonly type: 'reset'; readonly buildHash?: number };

export type WorkerOutMessage = { readonly type: 'preload'; readonly urls: readonly string[]; readonly priority: PrefetchPriority };

export interface CompiledRoutePattern {
	readonly segments: readonly string[];
	readonly chunkIds: readonly string[];
}

interface NetworkConnectionLike {
	readonly saveData?: boolean;
	readonly effectiveType?: string;
}

export function isConstrainedNetwork(): boolean {
	const conn = (globalThis.navigator as { readonly connection?: NetworkConnectionLike } | undefined)?.connection;
	if (conn === undefined) {
		return false;
	}
	if (conn.saveData === true) {
		return true;
	}
	return conn.effectiveType === '2g' || conn.effectiveType === 'slow-2g';
}

export function normalizeChunkBase(base: string): string {
	if (base.length === 0) {
		return '/_kv/';
	}
	return base.endsWith('/') ? base : `${base}/`;
}

export function extractChunkId(sym: string): string | null {
	const trimmed = sym.trim();
	if (trimmed.length === 0) {
		return null;
	}
	const hash = trimmed.indexOf('#');
	const raw = hash < 0 ? trimmed : trimmed.slice(0, hash);
	if (raw.length === 0 || /:|\/\/|\.\.|\\/.test(raw)) {
		return null;
	}
	return raw.replace(/^\/+/, '').replace(/\.js$/, '');
}

export function isContentHashedChunk(pathOrUrl: string): boolean {
	const clean = pathOrUrl.split(/[?#]/, 1)[0] ?? pathOrUrl;
	return /(?:^|\/)chunk-(?=[A-Za-z0-9_-]*\d)[A-Za-z0-9_-]{6,}\.js$|\.(?=[A-Za-z0-9_-]*\d)[A-Za-z0-9_-]{6,}\.js$/.test(clean);
}

export function resolveChunkUrl(symOrFile: string, chunkBase: string, buildHash?: number): string | null {
	const trimmed = symOrFile.trim();
	if (trimmed.length === 0) {
		return null;
	}
	const hash = trimmed.indexOf('#');
	const chunk = hash < 0 ? trimmed : trimmed.slice(0, hash);
	if (chunk.length === 0 || /:|\/\/|\.\.|\\/.test(chunk)) {
		return null;
	}
	let url: string;
	if (chunk.startsWith(chunkBase)) {
		url = chunk;
	} else {
		const rel = chunk.replace(/^\/+/, '');
		url = `${chunkBase}${rel.endsWith('.js') ? rel : `${rel}.js`}`;
	}
	if (buildHash !== undefined && buildHash !== 0 && !url.includes('?') && !isContentHashedChunk(url)) {
		return `${url}?v=${buildHash}`;
	}
	return url;
}

export function normalizeRoutePath(raw: string): string {
	const trimmed = raw.trim();
	if (trimmed.length === 0 || trimmed === '/') {
		return '/';
	}
	const q = trimmed.indexOf('?');
	const h = trimmed.indexOf('#');
	const end = q >= 0 && h >= 0 ? Math.min(q, h) : q >= 0 ? q : h >= 0 ? h : trimmed.length;
	const path = trimmed.slice(0, end);
	return path.length > 1 && path.endsWith('/') ? path.slice(0, -1) : path || '/';
}

export function splitSegments(pathname: string): string[] {
	const trimmed = pathname.replace(/^\/+|\/+$/g, '');
	return trimmed.length === 0 ? [] : trimmed.split('/').filter((s) => s.length > 0);
}

function isGroupSegment(seg: string): boolean {
	return seg.length > 2 && seg.startsWith('(') && seg.endsWith(')');
}

function isWildcardSegment(seg: string): boolean {
	return seg === '*' || seg.startsWith('*') || (seg.startsWith('[...') && seg.endsWith(']'));
}

function isParamSegment(seg: string): boolean {
	return (seg.startsWith(':') && seg.length > 1) || (seg.startsWith('[') && seg.endsWith(']') && !seg.startsWith('[...'));
}

export function compileDynamicRoutes(routes: Readonly<Record<string, readonly string[]>> | undefined): CompiledRoutePattern[] {
	if (routes === undefined) {
		return [];
	}
	const compiled: CompiledRoutePattern[] = [];
	for (const [pattern, chunkIds] of Object.entries(routes)) {
		const rawSegments = splitSegments(pattern);
		const segments = rawSegments.filter((s) => !isGroupSegment(s));
		if (segments.length !== rawSegments.length || segments.some((s) => isParamSegment(s) || isWildcardSegment(s))) {
			compiled.push({ segments, chunkIds });
		}
	}
	return compiled;
}

export function matchDynamicRoute(dynamicRoutes: readonly CompiledRoutePattern[], pathname: string): readonly string[] | undefined {
	if (dynamicRoutes.length === 0) {
		return undefined;
	}
	const pathSegs = splitSegments(pathname);
	let bestScore = -1;
	let bestChunks: readonly string[] | undefined;

	for (const entry of dynamicRoutes) {
		const pat = entry.segments;
		let score = 0;
		let matched = true;
		let consumedAll = false;

		for (let i = 0; i < pat.length; i += 1) {
			const seg = pat[i];
			if (seg === undefined) {
				break;
			}
			if (isWildcardSegment(seg)) {
				score = score * 4 + 1;
				consumedAll = true;
				break;
			}
			if (i >= pathSegs.length) {
				matched = false;
				break;
			}
			if (isParamSegment(seg)) {
				score = score * 4 + 2;
			} else if (pathSegs[i] === seg) {
				score = score * 4 + 3;
			} else {
				matched = false;
				break;
			}
		}

		if (matched && (consumedAll || pat.length === pathSegs.length) && score > bestScore) {
			bestScore = score;
			bestChunks = entry.chunkIds;
		}
	}

	return bestChunks;
}
