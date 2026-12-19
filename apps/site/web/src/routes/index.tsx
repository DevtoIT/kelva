import type { Component } from '@kelva/core';

import { CompilerSheet } from '~/components/home/CompilerSheet';
import { LayersSheet } from '~/components/home/LayersSheet';
import { LifecycleSheet } from '~/components/home/LifecycleSheet';
import { OverviewSheet } from '~/components/home/OverviewSheet';
import { PerformanceSheet } from '~/components/home/PerformanceSheet';

export const head = {
	title: 'Resumable Web UI and Polyglot SSR',
	description:
		'Kelva pairs a compact ES2022+ browser runtime with a Rust compiler (kelvac) that lowers TypeScript and TSX views into streaming SSR-IR and a binary state protocol (KBP).',
	canonical: 'https://kelva.dev/',
	meta: [
		{ property: 'og:title', content: 'Kelva - Resumable Web UI and Polyglot SSR' },
		{
			property: 'og:description',
			content:
				'Kelva pairs a compact ES2022+ browser runtime with a Rust compiler (kelvac) that lowers TypeScript and TSX views into streaming SSR-IR and a binary state protocol (KBP).',
		},
		{ property: 'og:url', content: 'https://kelva.dev/' },
	],
};

export const HomePage: Component = () => (
	<>
		<OverviewSheet />
		<LifecycleSheet />
		<CompilerSheet />
		<LayersSheet />
		<PerformanceSheet />
	</>
);

export default HomePage;
