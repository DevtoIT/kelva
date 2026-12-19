import { mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

import { CARGO_TARGET_DIR, E2E_ROOT, REPO_ROOT } from './env.ts';

export { CARGO_TARGET_DIR };
export const TESTBED_WEB_NM = join(E2E_ROOT, 'testbed/web/node_modules');
export const VITE_BIN = join(TESTBED_WEB_NM, '.bin/vite');

export async function linkLocalWebDeps(webDir: string): Promise<void> {
	const nmDir = join(webDir, 'node_modules');
	await mkdir(nmDir, { recursive: true });
	await symlink(join(TESTBED_WEB_NM, '@kelva'), join(nmDir, '@kelva'), 'dir');
	await symlink(join(TESTBED_WEB_NM, 'vite'), join(nmDir, 'vite'), 'dir');
	await symlink(join(TESTBED_WEB_NM, '.bin'), join(nmDir, '.bin'), 'dir');
}

export async function patchLocalCargoDeps(serverDir: string): Promise<void> {
	const cargoTomlPath = join(serverDir, 'Cargo.toml');
	const raw = await readFile(cargoTomlPath, 'utf8');
	const kelvaPath = JSON.stringify(join(REPO_ROOT, 'crates/runtime/kelva'));
	const hyperPath = JSON.stringify(join(REPO_ROOT, 'crates/runtime/kelva-hyper'));
	const patched = raw.replace(/^kelva = ".*"$/m, `kelva = { path = ${kelvaPath} }`).replace(/^kelva-hyper = ".*"$/m, `kelva-hyper = { path = ${hyperPath} }`);
	await writeFile(cargoTomlPath, patched, 'utf8');
}
