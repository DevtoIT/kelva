import { extractReleaseNotes } from './changelog-lib.ts';

const rawTag = process.argv[2]?.trim();
if (!rawTag) {
	console.error('Usage: node scripts/changelog-extract.ts <tag>');
	process.exit(1);
}

try {
	const body = extractReleaseNotes(rawTag);
	process.stdout.write(`${body}\n`);
} catch (error) {
	console.error(error instanceof Error ? error.message : String(error));
	process.exit(1);
}
