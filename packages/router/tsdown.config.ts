import { defineConfig } from 'tsdown';

export default defineConfig({
	entry: { index: 'src/index.ts', stream: 'src/stream.ts' },
	format: 'esm',
	platform: 'browser',
	target: 'es2022',
	dts: true,
	clean: true,
	copy: ['src/virtual.d.ts'],
	banner: { dts: '/// <reference path="./virtual.d.ts" />' },
	deps: { neverBundle: [/^@kelva\/core(?:\/.*)?$/] },
});
