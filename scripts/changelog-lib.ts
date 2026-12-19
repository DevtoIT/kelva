import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export type ChangelogType = 'breaking' | 'added' | 'changed' | 'fixed' | 'deprecated' | 'removed';

export interface ChangelogFragment {
	readonly filePath: string;
	readonly type: ChangelogType;
	readonly body: string;
}

export interface ChangelogReadResult {
	readonly entries: ChangelogFragment[];
	readonly errors: string[];
}

export const UNRELEASED_DIR = 'apps/site/changelog/unreleased';
export const CHANGELOG_PATH = 'apps/site/web/src/routes/changelog/index.mdx';

export const TYPE_SECTIONS: ReadonlyArray<readonly [ChangelogType, string]> = [
	['breaking', 'Breaking'],
	['added', 'Added'],
	['changed', 'Changed'],
	['fixed', 'Fixed'],
	['deprecated', 'Deprecated'],
	['removed', 'Removed'],
];

export const ALLOWED_TYPES: ReadonlySet<string> = new Set(TYPE_SECTIONS.map(([key]) => key));

export function escapeRegExp(value: string): string {
	return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function formatBulletBody(body: string): string {
	const trimmed = body.trim();
	return trimmed.startsWith('- ')
		? trimmed
		: `- ${trimmed
				.split(/\r?\n/)
				.map((line, index) => (index === 0 || line === '' ? line : `  ${line}`))
				.join('\n')}`;
}

export function parseChangelogFragment(filePath: string, raw: string): { readonly entry?: ChangelogFragment; readonly errors: string[] } {
	const errors: string[] = [];
	const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n([\s\S]*)$/.exec(raw);

	if (!match) {
		return { errors: [`${filePath}: missing YAML frontmatter delimited by ---`] };
	}

	const header = match[1] ?? '';
	const body = match[2] ?? '';
	const fields = new Map<string, string>();

	for (const line of header.split(/\r?\n/)) {
		const trimmed = line.trim();
		if (!trimmed) {
			continue;
		}
		const sep = trimmed.indexOf(':');
		if (sep === -1) {
			errors.push(`${filePath}: invalid frontmatter line "${trimmed}"`);
			continue;
		}
		const key = trimmed.slice(0, sep).trim();
		const value = trimmed
			.slice(sep + 1)
			.trim()
			.replace(/^['"]|['"]$/g, '');
		fields.set(key, value);
	}

	for (const key of fields.keys()) {
		if (key !== 'type') {
			errors.push(`${filePath}: unsupported frontmatter field "${key}" (only "type" is allowed)`);
		}
	}

	const type = fields.get('type');
	if (!type || !ALLOWED_TYPES.has(type)) {
		errors.push(`${filePath}: "type" must be one of ${[...ALLOWED_TYPES].join(', ')}`);
	}

	const trimmedBody = body.trim();
	if (!trimmedBody) {
		errors.push(`${filePath}: changelog entry body must not be empty`);
	}

	if (errors.length > 0 || !type) {
		return { errors };
	}

	return { entry: { filePath, type: type as ChangelogType, body: trimmedBody }, errors };
}

export function readUnreleasedFragments(dir: string = UNRELEASED_DIR): ChangelogReadResult {
	if (!existsSync(dir)) {
		return { entries: [], errors: [] };
	}

	const files = readdirSync(dir)
		.filter((name) => name.endsWith('.md'))
		.sort();

	const entries: ChangelogFragment[] = [];
	const errors: string[] = [];

	for (const file of files) {
		const filePath = join(dir, file);
		const raw = readFileSync(filePath, 'utf8');
		const parsed = parseChangelogFragment(filePath, raw);
		if (parsed.errors.length > 0) {
			errors.push(...parsed.errors);
			continue;
		}
		if (parsed.entry) {
			entries.push(parsed.entry);
		}
	}

	return { entries, errors };
}

export function extractReleaseNotes(rawTag: string, changelogPath: string = CHANGELOG_PATH): string {
	const tag = rawTag.startsWith('v') ? rawTag : `v${rawTag}`;
	const changelog = readFileSync(changelogPath, 'utf8');

	const headingPattern = new RegExp(`^## ${escapeRegExp(tag)}(?:\\s.*)?\\r?\\n`, 'm');
	const match = headingPattern.exec(changelog);
	if (!match) {
		throw new Error(`Version ${tag} not found in ${changelogPath}`);
	}

	const start = match.index + match[0].length;
	const rest = changelog.slice(start);
	const nextHeading = /^## /m.exec(rest);
	const body = (nextHeading ? rest.slice(0, nextHeading.index) : rest).trim();

	if (!body) {
		throw new Error(`Version ${tag} has an empty body in ${changelogPath}`);
	}

	return body;
}
