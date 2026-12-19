import { kelva } from '@kelva/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [kelva({ mode: 'ssr', config: '../kelva.toml', inlineLoader: true, inlineCssThreshold: 18_000, prefetch: true, nav: true })],
	resolve: { tsconfigPaths: true, alias: { 'react/jsx-runtime': '@kelva/core/jsx-runtime', 'react/jsx-dev-runtime': '@kelva/core/jsx-dev-runtime' } },
});
