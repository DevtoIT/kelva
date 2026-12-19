import { readUnreleasedFragments } from './changelog-lib.ts';

const { errors } = readUnreleasedFragments();

if (errors.length > 0) {
	for (const error of errors) {
		console.error(error);
	}
	process.exit(1);
}
