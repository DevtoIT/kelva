import type { Plugin } from 'vite';

import type { KelvaClientLazyOptions, KelvaClientLazyTransformResult, VirtualLazyChunk } from './client-lazy';
import type { KelvaJsxOptions, KelvaJsxTransformResult } from './jsx-transform';
import type { KelvaMdxOptions, KelvaMdxTransformResult, MdxFrontmatterPrimitive, MdxFrontmatterValue, ParsedMdxFrontmatter } from './mdx';
import type { KelvaMpaOptions } from './mpa';
import type { KelvaRoutesOptions } from './routes';
import type { ClientChunkEntry, ClientChunkKind, ClientRefBinding, ClientRouteEntry, ClientSplitManifest, KelvaSplitOptions, ManifestImport, ManifestStoreBinding } from './split';
import type { KelvaSsrAssetManifest, KelvaSsrOptions } from './ssr';

import { DEFAULT_LAZY_THRESHOLD_BYTES, DEFAULT_VIRTUAL_LAZY_PREFIX, kelvaClientLazy, transformKelvaClientLazy } from './client-lazy';
import { DEFAULT_VIRTUAL_PREFIXES, kelvaJsx, transformKelvaJsx } from './jsx-transform';
import { compileKelvaMdx, kelvaMdx, parseMdxFrontmatter } from './mdx';
import { kelvaMpa } from './mpa';
import { kelvaRoutes } from './routes';
import { getSplitEntryMap, kelvaSplit, loadSplitManifest, MANIFEST_PROTOCOL_VERSION } from './split';
import { kelvaSsr } from './ssr';

export type {
	ClientChunkEntry,
	ClientChunkKind,
	ClientRefBinding,
	ClientRouteEntry,
	ClientSplitManifest,
	KelvaClientLazyOptions,
	KelvaClientLazyTransformResult,
	KelvaJsxOptions,
	KelvaJsxTransformResult,
	KelvaMdxOptions,
	KelvaMdxTransformResult,
	KelvaMpaOptions,
	KelvaRoutesOptions,
	KelvaSplitOptions,
	KelvaSsrAssetManifest,
	KelvaSsrOptions,
	ManifestImport,
	ManifestStoreBinding,
	MdxFrontmatterPrimitive,
	MdxFrontmatterValue,
	ParsedMdxFrontmatter,
	VirtualLazyChunk,
};
export {
	compileKelvaMdx,
	DEFAULT_LAZY_THRESHOLD_BYTES,
	DEFAULT_VIRTUAL_LAZY_PREFIX,
	getSplitEntryMap,
	kelvaClientLazy,
	kelvaJsx,
	kelvaMdx,
	kelvaMpa,
	kelvaRoutes,
	kelvaSplit,
	kelvaSsr,
	loadSplitManifest,
	MANIFEST_PROTOCOL_VERSION,
	parseMdxFrontmatter,
	transformKelvaClientLazy,
	transformKelvaJsx,
};

export interface KelvaMpaPluginOptions {
	readonly mode?: 'mpa';
	readonly mdx?: KelvaMdxOptions | boolean;
	readonly lazy?: KelvaClientLazyOptions | boolean;
	readonly jsx?: KelvaJsxOptions | boolean;
	readonly pages?: KelvaMpaOptions | boolean;
	readonly split?: KelvaSplitOptions | false;
}

export interface KelvaSpaPluginOptions {
	readonly mode: 'spa';
	readonly mdx?: KelvaMdxOptions | boolean;
	readonly lazy?: KelvaClientLazyOptions | boolean;
	readonly jsx?: KelvaJsxOptions | boolean;
	readonly routes?: KelvaRoutesOptions | boolean;
	readonly split?: KelvaSplitOptions | false;
}

export interface KelvaSsrPluginOptions extends KelvaSsrOptions {
	readonly mode: 'ssr';
}

export type KelvaPluginOptions = KelvaMpaPluginOptions | KelvaSpaPluginOptions | KelvaSsrPluginOptions;

export function kelva(options: KelvaPluginOptions = {}): Plugin[] {
	if (options.mode === 'ssr') {
		return kelvaSsr(options);
	}
	const plugins: Plugin[] = [];
	if (options.mdx !== false) {
		plugins.push(kelvaMdx(typeof options.mdx === 'object' ? options.mdx : undefined));
	}
	if (options.lazy !== false) {
		plugins.push(kelvaClientLazy(typeof options.lazy === 'object' ? options.lazy : undefined));
	}
	const lazyVirtualPrefix =
		typeof options.lazy === 'object' && options.lazy.virtualPrefix
			? options.lazy.virtualPrefix.startsWith('\0')
				? options.lazy.virtualPrefix
				: `\0${options.lazy.virtualPrefix}`
			: undefined;
	if (options.jsx !== false) {
		const baseJsx = typeof options.jsx === 'object' ? options.jsx : {};
		const allowVirtualPrefixes =
			lazyVirtualPrefix !== undefined ? Array.from(new Set([...(baseJsx.allowVirtualPrefixes ?? DEFAULT_VIRTUAL_PREFIXES), lazyVirtualPrefix])) : baseJsx.allowVirtualPrefixes;
		plugins.push(kelvaJsx(allowVirtualPrefixes !== undefined ? { ...baseJsx, allowVirtualPrefixes } : baseJsx));
	}
	if (options.mode === 'spa') {
		if (options.routes !== false) {
			plugins.push(kelvaRoutes(typeof options.routes === 'object' ? options.routes : undefined));
		}
	} else if (options.pages !== false) {
		plugins.push(kelvaMpa(typeof options.pages === 'object' ? options.pages : undefined));
	}
	if (options.split !== undefined && options.split !== false) {
		plugins.push(kelvaSplit(options.split));
	}
	return plugins;
}
