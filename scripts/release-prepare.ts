import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs';

import type { ChangelogType } from './changelog-lib.ts';

import { CHANGELOG_PATH, escapeRegExp, formatBulletBody, readUnreleasedFragments, TYPE_SECTIONS, UNRELEASED_DIR } from './changelog-lib.ts';

interface PackageJson {
	version: string;
	optionalDependencies?: Record<string, string>;
}

const PACKAGE_JSON_PATHS = ['packages/core/package.json', 'packages/router/package.json', 'packages/vite/package.json', 'packages/create-kelva/package.json'];
const SITE_SERVER_CARGO_PATH = 'apps/site/server/Cargo.toml';
const TESTBED_SERVER_CARGO_PATH = 'e2e/testbed/server/Cargo.toml';

const rawVersion = process.argv[2]?.trim();
if (!rawVersion) {
	console.error('Usage: node scripts/release-prepare.ts <version>');
	process.exit(1);
}

const version = rawVersion.replace(/^v/, '');
if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) {
	console.error(`Invalid semver version: "${rawVersion}"`);
	process.exit(1);
}

const changelog = readFileSync(CHANGELOG_PATH, 'utf8');
const existingVersionPattern = new RegExp(`^## v${escapeRegExp(version)}(?:\\s|$)`, 'm');
if (existingVersionPattern.test(changelog)) {
	console.error(`${CHANGELOG_PATH} already contains v${version}`);
	process.exit(1);
}

const { entries, errors } = readUnreleasedFragments(UNRELEASED_DIR);
if (errors.length > 0) {
	for (const error of errors) {
		console.error(error);
	}
	process.exit(1);
}

if (entries.length === 0) {
	console.error(`No changelog fragments found in ${UNRELEASED_DIR}`);
	process.exit(1);
}

const grouped = new Map<ChangelogType, string[]>(TYPE_SECTIONS.map(([key]) => [key, []]));
for (const entry of entries) {
	grouped.get(entry.type)?.push(formatBulletBody(entry.body));
}

const today = new Date().toISOString().slice(0, 10);
const sectionParts = [`## v${version} (${today})`];

for (const [key, title] of TYPE_SECTIONS) {
	const items = grouped.get(key) ?? [];
	if (items.length === 0) {
		continue;
	}
	sectionParts.push(`\n### ${title}\n\n${items.join('\n')}`);
}

const releaseSection = sectionParts.join('\n');
const headingMatch = /^# Changelog\r?\n/m.exec(changelog);
if (!headingMatch) {
	console.error(`${CHANGELOG_PATH}: missing "# Changelog" heading`);
	process.exit(1);
}

const insertPos = headingMatch.index + headingMatch[0].length;
const before = changelog.slice(0, insertPos);
const after = changelog.slice(insertPos).replace(/^\r?\n*/, '');
const updatedChangelog = after ? `${before}\n${releaseSection}\n\n${after}` : `${before}\n${releaseSection}\n`;

function updateTomlTableVersion(source: string, tableName: string, nextVersion: string, filePath: string): string {
	const pattern = new RegExp(`(\\[${escapeRegExp(tableName)}\\](?:\\r?\\n(?!\\[)[^\\r\\n]*)*\\r?\\nversion\\s*=\\s*")[^"]+(")`);
	if (!pattern.test(source)) {
		throw new Error(`${filePath}: could not find version under [${tableName}]`);
	}
	return source.replace(pattern, `$1${nextVersion}$2`);
}

function updateWorkspaceCargoToml(source: string, nextVersion: string): string {
	let updated = updateTomlTableVersion(source, 'workspace.package', nextVersion, 'Cargo.toml');
	const versionFirst = /^([a-z0-9_-]+\s*=\s*\{[^\r\n]*?version\s*=\s*")[^"]+("[^\r\n]*?path\s*=\s*"crates\/[^"]+")/gm;
	const pathFirst = /^([a-z0-9_-]+\s*=\s*\{[^\r\n]*?path\s*=\s*"crates\/[^"]+"[^\r\n]*?version\s*=\s*")[^"]+(")/gm;
	let depMatches = 0;
	updated = updated
		.replace(versionFirst, (_, prefix: string, suffix: string) => {
			depMatches += 1;
			return `${prefix}${nextVersion}${suffix}`;
		})
		.replace(pathFirst, (_, prefix: string, suffix: string) => {
			depMatches += 1;
			return `${prefix}${nextVersion}${suffix}`;
		});
	if (depMatches === 0) {
		throw new Error('Cargo.toml: could not find workspace crate path dependencies to update');
	}
	return updated;
}

const plannedWrites: Array<{ readonly path: string; readonly content: string }> = [
	{ path: CHANGELOG_PATH, content: updatedChangelog },
	{ path: 'Cargo.toml', content: updateWorkspaceCargoToml(readFileSync('Cargo.toml', 'utf8'), version) },
];

if (existsSync(SITE_SERVER_CARGO_PATH)) {
	const siteCargoToml = readFileSync(SITE_SERVER_CARGO_PATH, 'utf8');
	plannedWrites.push({ path: SITE_SERVER_CARGO_PATH, content: updateTomlTableVersion(siteCargoToml, 'package', version, SITE_SERVER_CARGO_PATH) });
}

for (const pkgPath of PACKAGE_JSON_PATHS) {
	const pkg = JSON.parse(readFileSync(pkgPath, 'utf8')) as PackageJson;
	pkg.version = version;
	if (pkg.optionalDependencies) {
		for (const dep of Object.keys(pkg.optionalDependencies)) {
			if (dep.startsWith('@kelva/kelvac-')) {
				pkg.optionalDependencies[dep] = version;
			}
		}
	}
	plannedWrites.push({ path: pkgPath, content: `${JSON.stringify(pkg, null, '\t')}\n` });
}

for (const file of plannedWrites) {
	writeFileSync(file.path, file.content, 'utf8');
}

execFileSync('cargo', ['update', '--workspace', '--offline'], { stdio: 'inherit' });
if (existsSync(SITE_SERVER_CARGO_PATH)) {
	execFileSync('cargo', ['update', '--workspace', '--offline', '--manifest-path', SITE_SERVER_CARGO_PATH], { stdio: 'inherit' });
}
if (existsSync(TESTBED_SERVER_CARGO_PATH)) {
	execFileSync('cargo', ['update', '--workspace', '--offline', '--manifest-path', TESTBED_SERVER_CARGO_PATH], { stdio: 'inherit' });
}

for (const entry of entries) {
	unlinkSync(entry.filePath);
}
