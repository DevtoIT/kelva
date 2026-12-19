import type { TsdownPlugin } from 'tsdown';

import { brotliCompressSync, constants } from 'node:zlib';
import { defineConfig } from 'tsdown';

const LOADER_BUDGET_BYTES = 2048;

function sizeBudgetPlugin(budgetBytes: number): TsdownPlugin {
	return {
		name: 'kelva:size-budget',
		writeBundle(_options, bundle) {
			const chunk = Object.values(bundle).find((item) => item.type === 'chunk' && item.isEntry && item.fileName.endsWith('.js'));
			if (chunk?.type !== 'chunk') {
				return;
			}

			const raw = Buffer.from(chunk.code, 'utf8');
			const brotli = brotliCompressSync(raw, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } });
			const status = brotli.byteLength <= budgetBytes ? 'within' : 'over';
			const message = `@kelva/core/loader: ${raw.byteLength} B raw, ${brotli.byteLength} B brotli (${status} ${budgetBytes} B target)`;

			if (brotli.byteLength > budgetBytes) {
				this.error(message);
			}
			console.log(message);
		},
	};
}

export default defineConfig([
	{
		entry: {
			index: 'src/index.ts',
			internal: 'src/internal.ts',
			ext: 'src/ext.ts',
			lifecycle: 'src/ssr/lifecycle.ts',
			kbp: 'src/ssr/kbp.ts',
			rpc: 'src/ssr/rpc.ts',
			structural: 'src/ssr/structural.ts',
			stream: 'src/ssr/stream.ts',
			'chunk-helpers': 'src/ssr/chunk-helpers.ts',
			'dom-helpers': 'src/ssr/dom-helpers.ts',
			prefetch: 'src/prefetch.ts',
			'prefetch-worker': 'src/ssr/prefetch-worker.ts',
			'prefetch-sw': 'src/ssr/prefetch-sw.ts',
			'jsx-runtime': 'src/jsx-runtime.ts',
		},
		format: 'esm',
		platform: 'browser',
		target: 'es2022',
		dts: true,
		clean: false,
	},
	{
		entry: { loader: 'src/loader.ts' },
		format: 'esm',
		platform: 'browser',
		target: 'es2022',
		dts: true,
		minify: true,
		clean: false,
		outputOptions: { comments: false },
		plugins: [sizeBudgetPlugin(LOADER_BUDGET_BYTES)],
	},
]);
