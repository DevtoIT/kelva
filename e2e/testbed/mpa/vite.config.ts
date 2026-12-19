import { kelva } from '@kelva/vite';
import { defineConfig } from 'vite';

export default defineConfig({ root: 'src', plugins: [kelva({ mode: 'mpa' })], resolve: { tsconfigPaths: true }, build: { outDir: '../dist', emptyOutDir: true } });
