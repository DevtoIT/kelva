import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { kelva } from '@kelva/vite';
import tailwindcss from '@tailwindcss/vite';
import { FontaineTransform } from 'fontaine';
import { defineConfig } from 'vite';

const require = createRequire(import.meta.url);

export default defineConfig({
	plugins: [
		tailwindcss(),
		FontaineTransform.vite({
			fallbacks: {
				'Geist Variable': ['Helvetica Neue', 'Arial', 'Segoe UI', 'Roboto', 'Liberation Sans'],
				'Geist Mono Variable': ['Menlo', 'Monaco', 'Consolas', 'Courier New', 'Liberation Mono'],
			},
			resolvePath: (id) => {
				if (id.startsWith('@fontsource-variable/')) {
					return pathToFileURL(require.resolve(id));
				}
				return id;
			},
		}),
		kelva({ mode: 'ssr', config: '../kelva.toml', inlineCssThreshold: 18_000 }),
	],
	resolve: { tsconfigPaths: true },
});
