import { defineConfig } from 'tsdown';

export default defineConfig({
	entry: { index: 'src/index.ts' },
	format: 'esm',
	platform: 'node',
	target: 'es2022',
	dts: true,
	clean: true,
	fixedExtension: false,
	deps: {
		neverBundle: ['@mdx-js/mdx', /^@kelva\/core(?:\/.*)?$/, /^@kelva\/router(?:\/.*)?$/, 'magic-string', /^node:/, 'remark-gfm', 'rolldown', /^rolldown\//, 'source-map', 'vite'],
	},
});
