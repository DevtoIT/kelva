import type { Component } from '@kelva/core';

import { Slot } from '@kelva/router';

import { SiteFooter } from '~/components/SiteFooter';
import { SiteHeader } from '~/components/SiteHeader';

import '../global.css';

export const head = { title: 'Kelva - %title%' };

export const RootLayout: Component = () => (
	<div class="flex min-h-screen flex-col bg-desk text-body antialiased">
		<a
			href="#main-content"
			class="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:border-2 focus:border-ink focus:bg-paper focus:px-4 focus:py-2 focus:text-sm focus:font-semibold focus:text-ink">
			Skip to main content
		</a>
		<SiteHeader />
		<main id="main-content" class="flex-1 px-0 pt-0 pb-1 md:px-5 md:pt-7 md:pb-2">
			<Slot />
		</main>
		<SiteFooter />
	</div>
);

export default RootLayout;
