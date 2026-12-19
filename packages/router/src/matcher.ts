import type { AnyRouteDefinition, PathParams, PathParamValues, RouteDefinition, RouteMatch, RouterLocation, SearchParamsInput } from './types';

import { normalizePathname } from './url';

type SegmentKind = 'static' | 'param' | 'wildcard';

interface CompiledSegment {
	readonly kind: SegmentKind;
	readonly value: string;
	readonly raw: string;
}

export interface CompiledRoute {
	readonly route: AnyRouteDefinition;
	readonly pattern: string;
	readonly segments: readonly CompiledSegment[];
	readonly isNotFound: boolean;
	readonly children: readonly CompiledRoute[];
}

interface MatchCandidate {
	readonly matches: RouteMatch[];
	readonly ranks: readonly number[];
	readonly treeDepth: number;
}

interface NotFoundCandidate extends MatchCandidate {
	readonly prefixLength: number;
}

const STATIC_RANK = 3;
const PARAM_RANK = 2;
const WILDCARD_RANK = 1;

function safeDecode(segment: string): string {
	try {
		return decodeURIComponent(segment);
	} catch {
		return segment;
	}
}

function isGroupSegment(segment: string): boolean {
	return segment.length > 2 && segment.startsWith('(') && segment.endsWith(')');
}

function parseCatchAllSegment(segment: string): string | null {
	if (segment === '*') {
		return '*';
	}
	if (segment.startsWith('*') && segment.length > 1) {
		return segment.slice(1);
	}
	if (segment.startsWith('[...') && segment.endsWith(']') && segment.length > 5) {
		return segment.slice(4, -1);
	}
	return null;
}

function parseParamSegment(segment: string): string | null {
	if (segment.startsWith(':') && segment.length > 1) {
		return segment.slice(1);
	}
	if (segment.startsWith('[') && segment.endsWith(']') && !segment.startsWith('[...') && segment.length > 2) {
		return segment.slice(1, -1);
	}
	return null;
}

export function stripBase(pathname: string, base: string): string {
	const normalized = normalizePathname(pathname);
	if (base === '') {
		return normalized;
	}
	if (normalized === base) {
		return '/';
	}
	if (normalized.startsWith(`${base}/`)) {
		return normalized.slice(base.length);
	}
	return normalized;
}

export function toURLSearchParams(input: SearchParamsInput): URLSearchParams {
	if (input instanceof URLSearchParams) {
		return new URLSearchParams(input);
	}
	if (typeof input === 'string') {
		return new URLSearchParams(input);
	}
	const params = new URLSearchParams();
	for (const [key, value] of Object.entries(input)) {
		if (value !== null && value !== undefined) {
			params.set(key, String(value));
		}
	}
	return params;
}

export function formatSearch(input?: SearchParamsInput): string {
	if (input === undefined) {
		return '';
	}
	const serialized = toURLSearchParams(input).toString();
	return serialized === '' ? '' : `?${serialized}`;
}

export function parseLocation(input: string, currentPathname = '/', base = ''): RouterLocation {
	const fallbackPath = stripBase(currentPathname, base);
	let parsed: URL;
	try {
		parsed = new URL(input, `http://kelva.local${normalizePathname(currentPathname)}`);
	} catch {
		return { pathname: fallbackPath, search: '', hash: '', href: fallbackPath };
	}
	const pathname = stripBase(parsed.pathname, base);
	const search = parsed.search;
	const hash = parsed.hash;
	return { pathname, search, hash, href: `${pathname}${search}${hash}` };
}

function splitPathSegments(pathname: string): string[] {
	const trimmed = pathname.replace(/^\/+|\/+$/g, '');
	if (trimmed === '') {
		return [];
	}
	return trimmed.split('/').filter((segment) => segment.length > 0);
}

function formatPatternSegment(seg: CompiledSegment): string {
	if (seg.kind === 'wildcard') {
		return seg.value === '*' ? '*' : `*${seg.value}`;
	}
	if (seg.kind === 'param') {
		return `:${seg.value}`;
	}
	return seg.value;
}

function joinRoutePaths(parentPattern: string, segments: readonly CompiledSegment[]): string {
	const parentNorm = parentPattern === '' || parentPattern === '/' ? '' : normalizePathname(parentPattern);
	if (segments.length === 0) {
		return parentNorm === '' ? '/' : parentNorm;
	}
	return `${parentNorm}/${segments.map(formatPatternSegment).join('/')}`;
}

function compileSegments(path: string): CompiledSegment[] {
	const raw = splitPathSegments(path);
	const segments: CompiledSegment[] = [];
	for (const part of raw) {
		if (isGroupSegment(part)) {
			continue;
		}
		const catchAll = parseCatchAllSegment(part);
		if (catchAll !== null) {
			segments.push({ kind: 'wildcard', value: catchAll, raw: part });
			break;
		}
		const param = parseParamSegment(part);
		if (param !== null) {
			segments.push({ kind: 'param', value: param, raw: part });
			continue;
		}
		segments.push({ kind: 'static', value: part, raw: part });
	}
	return segments;
}

export function compileRoutes(routes: readonly AnyRouteDefinition[], parentPattern = ''): CompiledRoute[] {
	return routes.map((route) => {
		const segments = compileSegments(route.path);
		const pattern = joinRoutePaths(parentPattern, segments);
		const children = route.children !== undefined && route.children.length > 0 ? compileRoutes(route.children, pattern) : [];
		return { route, pattern, segments, isNotFound: route.notFound === true, children };
	});
}

function compareRanks(a: readonly number[], b: readonly number[]): number {
	const minLen = Math.min(a.length, b.length);
	for (let i = 0; i < minLen; i += 1) {
		const rankA = a[i] ?? 0;
		const rankB = b[i] ?? 0;
		if (rankA !== rankB) {
			return rankA - rankB;
		}
	}
	// Shorter rank vector wins when both matched the same segments (exact match beats 0-length catch-all).
	return b.length - a.length;
}

function compareCandidates(a: MatchCandidate, b: MatchCandidate): number {
	const rankDiff = compareRanks(a.ranks, b.ranks);
	if (rankDiff !== 0) {
		return rankDiff;
	}
	return a.treeDepth - b.treeDepth;
}

function compareNotFoundCandidates(a: NotFoundCandidate, b: NotFoundCandidate): number {
	if (a.prefixLength !== b.prefixLength) {
		return a.prefixLength - b.prefixLength;
	}
	return compareCandidates(a, b);
}

function expandLayouts(route: AnyRouteDefinition, matchedPathname: string, params: Record<string, string>): RouteMatch[] {
	const layouts = route.layouts;
	if (layouts === undefined || layouts.length === 0) {
		return [];
	}
	const result: RouteMatch[] = [];
	for (const layout of layouts) {
		result.push({ route: layout, pattern: layout.path === '' ? '/' : normalizePathname(layout.path), pathname: matchedPathname, params });
	}
	return result;
}

interface SegmentMatchResult {
	readonly cursor: number;
	readonly params: Record<string, string>;
	readonly ranks: number[];
	readonly nonWildcardCount: number;
}

function matchNodeSegments(segments: readonly CompiledSegment[], pathSegments: readonly string[], offset: number, parentParams: Record<string, string>): SegmentMatchResult | null {
	const localParams: Record<string, string> = { ...parentParams };
	const ranks: number[] = [];
	let cursor = offset;
	let nonWildcardCount = 0;

	for (const seg of segments) {
		if (seg.kind === 'wildcard') {
			const rest = pathSegments.slice(cursor).map(safeDecode).join('/');
			localParams[seg.value] = rest;
			cursor = pathSegments.length;
			ranks.push(WILDCARD_RANK);
			break;
		}
		if (cursor >= pathSegments.length) {
			return null;
		}
		const current = pathSegments[cursor];
		if (current === undefined) {
			return null;
		}
		if (seg.kind === 'static') {
			if (current !== seg.value) {
				return null;
			}
			ranks.push(STATIC_RANK);
			cursor += 1;
			nonWildcardCount += 1;
			continue;
		}
		localParams[seg.value] = safeDecode(current);
		ranks.push(PARAM_RANK);
		cursor += 1;
		nonWildcardCount += 1;
	}

	return { cursor, params: localParams, ranks, nonWildcardCount };
}

function matchBranch(
	nodes: readonly CompiledRoute[],
	pathSegments: readonly string[],
	offset: number,
	parentParams: Record<string, string>,
	notFound: boolean,
): NotFoundCandidate | null {
	let best: NotFoundCandidate | null = null;
	const compare = notFound ? compareNotFoundCandidates : compareCandidates;

	for (const node of nodes) {
		if (!notFound && node.isNotFound) {
			continue;
		}

		const segResult = matchNodeSegments(node.segments, pathSegments, offset, parentParams);
		if (segResult === null) {
			continue;
		}

		const matchedPathname = segResult.cursor === 0 ? '/' : `/${pathSegments.slice(0, segResult.cursor).join('/')}`;
		const selfMatch: RouteMatch = { route: node.route, pattern: node.pattern, pathname: matchedPathname, params: segResult.params };
		const selfMatches = [...expandLayouts(node.route, matchedPathname, segResult.params), selfMatch];

		if (notFound) {
			if (node.isNotFound) {
				const candidate: NotFoundCandidate = { matches: selfMatches, ranks: segResult.ranks, treeDepth: 1, prefixLength: segResult.nonWildcardCount };
				if (best === null || compare(candidate, best) > 0) {
					best = candidate;
				}
			}
		} else if (segResult.cursor === pathSegments.length) {
			const canRenderAsLeaf = node.children.length === 0 || node.route.component !== undefined || node.route.load !== undefined;
			if (canRenderAsLeaf) {
				const candidate: NotFoundCandidate = { matches: selfMatches, ranks: segResult.ranks, treeDepth: 1, prefixLength: 0 };
				if (best === null || compare(candidate, best) > 0) {
					best = candidate;
				}
			}
		}

		if (node.children.length > 0) {
			const childCandidate = matchBranch(node.children, pathSegments, segResult.cursor, segResult.params, notFound);
			if (childCandidate !== null) {
				const candidate: NotFoundCandidate = {
					matches: [...selfMatches, ...childCandidate.matches],
					ranks: [...segResult.ranks, ...childCandidate.ranks],
					treeDepth: 1 + childCandidate.treeDepth,
					prefixLength: segResult.nonWildcardCount + childCandidate.prefixLength,
				};
				if (best === null || compare(candidate, best) > 0) {
					best = candidate;
				}
			}
		}
	}

	return best;
}

export function matchCompiledRoutes(compiled: readonly CompiledRoute[], pathname: string): RouteMatch[] {
	const normalized = normalizePathname(pathname);
	const pathSegments = splitPathSegments(normalized);
	const result = matchBranch(compiled, pathSegments, 0, {}, false);
	if (result !== null) {
		return result.matches;
	}
	const notFoundResult = matchBranch(compiled, pathSegments, 0, {}, true);
	return notFoundResult === null ? [] : notFoundResult.matches;
}

export function matchRoutes(routes: readonly AnyRouteDefinition[], pathname: string): RouteMatch[] {
	return matchCompiledRoutes(compileRoutes(routes), pathname);
}

export function defineRoute<
	const Path extends string,
	Params extends Record<string, string> = PathParams<Path>,
	const Children extends readonly AnyRouteDefinition[] = readonly [],
>(route: RouteDefinition<Path, Params, Children>): RouteDefinition<Path, Params, Children> {
	return route;
}

export function buildPath<Path extends string>(
	...args: keyof PathParamValues<Path> extends never
		? [template: Path, params?: Record<string, string | number>, search?: SearchParamsInput]
		: [template: Path, params: PathParamValues<Path>, search?: SearchParamsInput]
): string {
	const [template, params, search] = args;
	const paramMap = (params ?? {}) as Record<string, string | number | undefined>;
	const builtSegments: string[] = [];

	for (const seg of compileSegments(template)) {
		if (seg.kind === 'wildcard') {
			const wildcard = paramMap[seg.value];
			if (wildcard !== undefined) {
				const encodedParts = String(wildcard)
					.replace(/^\/+|\/+$/g, '')
					.split('/')
					.filter((part) => part.length > 0)
					.map((part) => encodeURIComponent(part));
				builtSegments.push(...encodedParts);
			}
			break;
		}
		if (seg.kind === 'param') {
			const value = paramMap[seg.value];
			if (value === undefined) {
				throw new Error(`Missing required route parameter "${seg.raw}" for path "${template}"`);
			}
			builtSegments.push(encodeURIComponent(String(value)));
			continue;
		}
		builtSegments.push(seg.value);
	}

	const pathname = builtSegments.length === 0 ? '/' : `/${builtSegments.join('/')}`;
	return `${pathname}${formatSearch(search)}`;
}
