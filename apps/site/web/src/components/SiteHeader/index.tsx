import type { Component } from '@kelva/core';

import { Link } from '@kelva/router';

import { DocsSearch } from '~/components/docs/DocsSearch';
import { KelvaLogo } from '~/components/KelvaLogo';
import { ThemeToggle } from '~/components/ThemeToggle';

const NAV_LINK_CLASS =
	'inline-flex min-h-11 items-center px-3 py-2 text-[0.8125rem] font-semibold uppercase tracking-[0.07em] text-ink transition hover:text-accent sm:min-h-14 sm:py-0';
const NAV_LINK_ACTIVE_CLASS = 'shadow-[inset_0_-4px_0_var(--accent)]';

export const SiteHeader: Component = () => (
	<header class="sticky top-0 z-30 border-b-2 border-ink bg-paper">
		<div class="mx-auto flex min-h-14 max-w-[1400px] flex-wrap items-center gap-x-3.5 gap-y-2 px-4 sm:px-6">
			<Link to="/" prefetch="hover" aria-label="Kelva home" class="inline-flex min-h-11 items-center gap-2.5 text-ink no-underline hover:text-ink sm:min-h-0">
				<KelvaLogo />
				<span class="text-xl font-bold tracking-tight">kelva</span>
			</Link>

			<nav
				aria-label="Primary"
				class="order-5 -mx-4 flex w-[calc(100%+2rem)] overflow-x-auto border-t border-rule-subtle px-2 sm:order-none sm:mx-0 sm:ml-auto sm:w-auto sm:border-t-0 sm:px-0">
				<Link to="/" exact prefetch="hover" class={NAV_LINK_CLASS} activeClass={NAV_LINK_ACTIVE_CLASS}>
					Home
				</Link>
				<Link to="/docs" prefetch="hover" class={NAV_LINK_CLASS} activeClass={NAV_LINK_ACTIVE_CLASS}>
					Docs
				</Link>
				<Link to="/changelog" prefetch="hover" class={NAV_LINK_CLASS} activeClass={NAV_LINK_ACTIVE_CLASS}>
					Changelog
				</Link>
				<a href="https://github.com/devtoit/kelva" target="_blank" rel="noreferrer" class={NAV_LINK_CLASS}>
					GitHub
				</a>
			</nav>

			<div class="ml-auto flex items-center gap-2 sm:ml-0">
				<DocsSearch />
				<ThemeToggle />
			</div>
		</div>
	</header>
);

export default SiteHeader;
