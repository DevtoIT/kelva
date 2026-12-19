import { readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { DOCS_FLAT, DOCS_NAV } from '../web/src/components/docs/nav.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SITE_DIR = path.resolve(__dirname, '..');
const DOCS_DIR = path.join(SITE_DIR, 'web/src/routes/docs');
const CHANGELOG_FILE = path.join(SITE_DIR, 'web/src/routes/changelog/index.mdx');
const TOC_OUT = path.join(SITE_DIR, 'web/src/components/docs/docs-toc.gen.ts');
const SEARCH_OUT = path.join(SITE_DIR, 'web/public/docs-search.json');

interface DocHeading {
	id: string;
	text: string;
	level: 2 | 3;
}

interface DocTocPage {
	to: string;
	headings: DocHeading[];
}

interface DocSearchEntry {
	to: string;
	title: string;
	section: string;
	description: string;
	headings: string[];
	excerpt: string;
}

interface ChangelogRelease {
	id: string;
	label: string;
	date: string;
}

function slugifyHeading(rawText: string, used: Set<string>, counts: Map<string, number>): string | null {
	const base = rawText
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, '-')
		.replace(/^-+|-+$/g, '');
	if (!base) {
		return null;
	}
	if (!used.has(base)) {
		used.add(base);
		counts.set(base, 1);
		return base;
	}
	let n = (counts.get(base) ?? 1) + 1;
	while (used.has(`${base}-${n}`)) {
		n += 1;
	}
	const id = `${base}-${n}`;
	used.add(id);
	counts.set(base, n);
	return id;
}

function stripInlineMarkdown(input: string): string {
	const codeSpans: string[] = [];
	const protectedText = input.replace(/`([^`]+)`/g, (_m, code: string) => {
		const idx = codeSpans.push(code) - 1;
		return `@@KELVACODE${idx}@@`;
	});
	const stripped = protectedText
		.replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
		.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
		.replace(/<[^>]+>/g, '')
		.replace(/(\*\*|__)(.*?)\1/g, '$2')
		.replace(/(\*|_)(.*?)\1/g, '$2')
		.replace(/~~(.*?)~~/g, '$1')
		.replace(/\\([\\`*_{}[\]()#+\-.!])/g, '$1');
	return stripped
		.replace(/@@KELVACODE(\d+)@@/g, (_m, idx: string) => codeSpans[Number(idx)] ?? '')
		.replace(/\s+/g, ' ')
		.trim();
}

function parseFrontmatter(source: string): { title: string; description: string; body: string } {
	const normalized = source.replace(/\r\n/g, '\n');
	if (!normalized.startsWith('---\n')) {
		return { title: '', description: '', body: normalized };
	}
	const endMatch = /\n---(?:\n|$)/.exec(normalized.slice(3));
	if (!endMatch) {
		return { title: '', description: '', body: normalized };
	}
	const endIdx = 3 + endMatch.index;
	const rawFm = normalized.slice(4, endIdx);
	const body = normalized.slice(endIdx + endMatch[0].length);
	let title = '';
	let description = '';
	for (const line of rawFm.split('\n')) {
		const match = /^([a-zA-Z0-9_-]+):\s*(.*)$/.exec(line.trim());
		if (!match) {
			continue;
		}
		const key = match[1];
		const value = match[2].trim().replace(/^(['"])(.*)\1$/, '$2');
		if (key === 'title') {
			title = value;
		} else if (key === 'description') {
			description = value;
		}
	}
	return { title, description, body };
}

function extractHeadingsAndExcerpt(body: string): { headings: DocHeading[]; excerpt: string; h1: string } {
	const lines = body.split('\n');
	const headings: DocHeading[] = [];
	const usedIds = new Set<string>();
	const counts = new Map<string, number>();
	const textChunks: string[] = [];
	let h1 = '';
	let inFence = false;
	let fenceChar = '';
	let fenceLen = 0;

	for (const rawLine of lines) {
		const trimmed = rawLine.trim();

		const fenceMatch = /^(`{3,}|~{3,})/.exec(trimmed);
		if (fenceMatch) {
			const marker = fenceMatch[1];
			if (!inFence) {
				inFence = true;
				fenceChar = marker[0];
				fenceLen = marker.length;
			} else if (marker[0] === fenceChar && marker.length >= fenceLen && trimmed.slice(marker.length).trim() === '') {
				inFence = false;
			}
			continue;
		}
		if (inFence) {
			continue;
		}

		if (trimmed.startsWith('import ') || trimmed.startsWith('export ')) {
			continue;
		}

		const headingMatch = /^(#{1,6})\s+(.+?)(?:\s+#+)?\s*$/.exec(trimmed);
		if (headingMatch) {
			const level = headingMatch[1].length;
			const rawHeading = headingMatch[2].trim();
			const id = slugifyHeading(rawHeading, usedIds, counts);
			const text = stripInlineMarkdown(rawHeading);
			if (!text) {
				continue;
			}
			if (level === 1 && !h1) {
				h1 = text;
			} else if ((level === 2 || level === 3) && id) {
				headings.push({ id, text, level });
			}
			continue;
		}

		if (!trimmed || trimmed.startsWith('<') || trimmed.startsWith('</') || /^\|?[\s:-]+\|/.test(trimmed)) {
			continue;
		}

		const cleaned = stripInlineMarkdown(
			trimmed
				.replace(/^[-*+]\s+/, '')
				.replace(/^\d+\.\s+/, '')
				.replace(/^>\s*/, ''),
		);
		if (cleaned) {
			textChunks.push(cleaned);
		}
	}

	const joined = textChunks.join(' ').replace(/\s+/g, ' ').trim();
	const excerpt = joined.length > 260 ? `${joined.slice(0, 257).trimEnd()}...` : joined;

	return { headings, excerpt, h1 };
}

function walkMdxFiles(dir: string): string[] {
	const results: string[] = [];
	for (const entry of readdirSync(dir)) {
		const full = path.join(dir, entry);
		const st = statSync(full);
		if (st.isDirectory()) {
			results.push(...walkMdxFiles(full));
		} else if (entry === 'index.mdx') {
			results.push(full);
		}
	}
	return results;
}

function fileToRoute(filePath: string): string {
	const rel = path.relative(DOCS_DIR, path.dirname(filePath)).replace(/\\/g, '/');
	if (!rel || rel === '.') {
		return '/docs';
	}
	return `/docs/${rel}`;
}

function buildSectionMap(): Map<string, string> {
	const map = new Map<string, string>();
	for (const group of DOCS_NAV) {
		for (const item of group.items) {
			map.set(item.to, group.label);
		}
		for (const sub of group.groups) {
			for (const item of sub.items) {
				map.set(item.to, `${group.label} · ${sub.label}`);
			}
		}
	}
	return map;
}

function formatTsString(value: string): string {
	const escaped = value.replace(/\\/g, '\\\\').replace(/'/g, "\\'");
	return `'${escaped}'`;
}

function extractChangelogReleases(): ChangelogRelease[] {
	const source = readFileSync(CHANGELOG_FILE, 'utf8');
	const { body } = parseFrontmatter(source);
	const { headings } = extractHeadingsAndExcerpt(body);
	const releases: ChangelogRelease[] = [];
	for (const heading of headings) {
		if (heading.level !== 2) {
			continue;
		}
		const versionMatch = /^(v?\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)(?:\s*\(([^)]+)\))?/.exec(heading.text);
		releases.push({ id: heading.id, label: versionMatch?.[1] ?? heading.text, date: versionMatch?.[2] ?? '' });
	}
	return releases;
}

function main(): void {
	const sectionMap = buildSectionMap();
	const navOrder = new Map<string, number>(DOCS_FLAT.map((item, idx) => [item.to, idx]));
	const files = walkMdxFiles(DOCS_DIR).sort((a, b) => a.localeCompare(b));
	const fileRoutes = new Set(files.map(fileToRoute));
	const navRoutes = new Set(DOCS_FLAT.map((item) => item.to));
	const missingFromNav = [...fileRoutes].filter((route) => !navRoutes.has(route));
	const missingFromFiles = [...navRoutes].filter((route) => !fileRoutes.has(route));
	if (missingFromNav.length > 0 || missingFromFiles.length > 0) {
		const details: string[] = [];
		if (missingFromNav.length > 0) {
			details.push(`Docs .mdx routes missing from DOCS_NAV: ${missingFromNav.join(', ')}`);
		}
		if (missingFromFiles.length > 0) {
			details.push(`DOCS_NAV routes missing .mdx files: ${missingFromFiles.join(', ')}`);
		}
		throw new Error(`DOCS_NAV and docs routes are out of sync.\n${details.join('\n')}`);
	}

	const tocPages: DocTocPage[] = [];
	const searchEntries: DocSearchEntry[] = [];

	for (const file of files) {
		const source = readFileSync(file, 'utf8');
		const route = fileToRoute(file);
		const { title, description, body } = parseFrontmatter(source);
		const { headings, excerpt, h1 } = extractHeadingsAndExcerpt(body);

		tocPages.push({ to: route, headings });
		searchEntries.push({ to: route, title: title || h1 || route, section: sectionMap.get(route) ?? 'Documentation', description, headings: headings.map((h) => h.text), excerpt });
	}

	const byNavOrder = (a: { to: string }, b: { to: string }): number => {
		const ia = navOrder.get(a.to) ?? Number.MAX_SAFE_INTEGER;
		const ib = navOrder.get(b.to) ?? Number.MAX_SAFE_INTEGER;
		return ia !== ib ? ia - ib : a.to.localeCompare(b.to);
	};

	tocPages.sort(byNavOrder);
	searchEntries.sort(byNavOrder);
	const changelogReleases = extractChangelogReleases();

	const tocLines: string[] = [
		'// biome-ignore-all format: generated by apps/site/scripts/gen-docs-index.ts',
		'// @generated by apps/site/scripts/gen-docs-index.ts. Do not edit.',
		'',
		'export interface DocTocHeading {',
		'\treadonly id: string;',
		'\treadonly text: string;',
		'\treadonly level: number;',
		'}',
		'',
		'export interface DocTocPage {',
		'\treadonly to: string;',
		'\treadonly headings: readonly DocTocHeading[];',
		'}',
		'',
		'export interface DocPagerEntry {',
		'\treadonly to: string;',
		'\treadonly prevTo: string;',
		'\treadonly prevTitle: string;',
		'\treadonly nextTo: string;',
		'\treadonly nextTitle: string;',
		'}',
		'',
		'export interface ChangelogRelease {',
		'\treadonly id: string;',
		'\treadonly label: string;',
		'\treadonly date: string;',
		'}',
		'',
		'export const DOCS_TOC_PAGES: readonly DocTocPage[] = [',
	];

	for (const page of tocPages) {
		tocLines.push('\t{');
		tocLines.push(`\t\tto: ${formatTsString(page.to)},`);
		if (page.headings.length === 0) {
			tocLines.push('\t\theadings: [],');
		} else {
			tocLines.push('\t\theadings: [');
			for (const h of page.headings) {
				tocLines.push(`\t\t\t{ id: ${formatTsString(h.id)}, text: ${formatTsString(h.text)}, level: ${h.level} },`);
			}
			tocLines.push('\t\t],');
		}
		tocLines.push('\t},');
	}
	tocLines.push('];');
	tocLines.push('');
	tocLines.push('export const DOCS_TOC_PATHS: readonly string[] = [');
	for (const page of tocPages) {
		if (page.headings.length > 0) {
			tocLines.push(`\t${formatTsString(page.to)},`);
		}
	}
	tocLines.push('];');
	tocLines.push('');
	tocLines.push('export const DOCS_PAGER_ENTRIES: readonly DocPagerEntry[] = [');

	for (let i = 0; i < DOCS_FLAT.length; i += 1) {
		const item = DOCS_FLAT[i];
		const prev = i > 0 ? DOCS_FLAT[i - 1] : undefined;
		const next = i < DOCS_FLAT.length - 1 ? DOCS_FLAT[i + 1] : undefined;
		tocLines.push(
			`\t{ to: ${formatTsString(item.to)}, prevTo: ${formatTsString(prev?.to ?? '')}, prevTitle: ${formatTsString(prev?.title ?? '')}, nextTo: ${formatTsString(next?.to ?? '')}, nextTitle: ${formatTsString(next?.title ?? '')} },`,
		);
	}

	tocLines.push('];');
	tocLines.push('');
	tocLines.push('export const DOCS_PAGER_PATHS: readonly string[] = [');
	for (let i = 0; i < DOCS_FLAT.length; i += 1) {
		const item = DOCS_FLAT[i];
		if (DOCS_FLAT.length > 1) {
			tocLines.push(`\t${formatTsString(item.to)},`);
		}
	}
	tocLines.push('];');
	tocLines.push('');
	tocLines.push('export const CHANGELOG_RELEASES: readonly ChangelogRelease[] = [');
	for (const release of changelogReleases) {
		tocLines.push(`\t{ id: ${formatTsString(release.id)}, label: ${formatTsString(release.label)}, date: ${formatTsString(release.date)} },`);
	}
	tocLines.push('];');
	tocLines.push('');

	writeFileSync(TOC_OUT, tocLines.join('\n'), 'utf8');
	writeFileSync(SEARCH_OUT, `${JSON.stringify(searchEntries, null, '\t')}\n`, 'utf8');
}

main();
