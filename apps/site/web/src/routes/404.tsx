import type { Component } from '@kelva/core';

import { Link } from '@kelva/router';

import { Sheet } from '~/components/Sheet';

export const head = { title: 'Page not found', description: 'The requested page does not exist on this site.' };

export const NotFoundPage: Component = () => (
	<Sheet ariaLabel="Page not found" headerLeft="Kelva · Error 404" headerRight="Route not found" footerLeft="Kelva" footerRight="404">
		<div class="py-8">
			<div class="mb-2 font-mono text-xs font-semibold uppercase tracking-[0.08em] text-accent">Error 404</div>
			<h1 class="m-0 text-[clamp(2rem,4vw,3rem)] leading-tight font-bold tracking-tight text-ink">Page not found</h1>
			<p class="mt-3 mb-6 text-base leading-relaxed text-dim">The page you requested does not exist or has moved.</p>
			<div class="flex flex-wrap gap-3">
				<Link
					to="/"
					prefetch="hover"
					class="inline-flex min-h-11 items-center border-[1.5px] border-ink bg-ink px-4 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-paper no-underline transition hover:border-accent hover:bg-accent hover:text-accent-ink">
					Return home
				</Link>
				<Link
					to="/docs"
					prefetch="hover"
					class="inline-flex min-h-11 items-center border-[1.5px] border-ink bg-paper px-4 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-ink no-underline transition hover:bg-th">
					Browse documentation
				</Link>
			</div>
		</div>
	</Sheet>
);

export default NotFoundPage;
