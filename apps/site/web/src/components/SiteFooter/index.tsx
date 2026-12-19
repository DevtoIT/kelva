import type { Component } from '@kelva/core';

import { Link } from '@kelva/router';

import { KelvaLogo } from '~/components/KelvaLogo';

const FOOTER_LINK_CLASS = 'inline-flex items-center text-[0.8125rem] font-semibold uppercase tracking-[0.08em] text-ink no-underline transition hover:text-accent';

export const SiteFooter: Component = () => (
	<footer class="content-auto mt-6 border-t-2 border-ink bg-paper">
		<div class="mx-auto max-w-[1360px] px-[var(--sheet-px)] py-7">
			<div class="flex flex-col gap-6 md:flex-row md:items-start md:justify-between">
				<div class="flex flex-col gap-2">
					<Link to="/" prefetch="hover" aria-label="Kelva home" class="inline-flex items-center gap-2.5 text-ink no-underline hover:text-ink">
						<KelvaLogo width={22} height={20} />
						<span class="text-lg font-bold tracking-tight">kelva</span>
					</Link>
					<p class="m-0 text-sm text-dim">Polyglot SSR &amp; Resumable UI</p>
				</div>

				<nav aria-label="Footer" class="flex flex-wrap items-center gap-x-6 gap-y-2.5">
					<Link to="/" prefetch="hover" class={FOOTER_LINK_CLASS}>
						Home
					</Link>
					<Link to="/docs" prefetch="hover" class={FOOTER_LINK_CLASS}>
						Docs
					</Link>
					<Link to="/changelog" prefetch="hover" class={FOOTER_LINK_CLASS}>
						Changelog
					</Link>
					<a href="https://github.com/devtoit/kelva" target="_blank" rel="noreferrer" class={FOOTER_LINK_CLASS}>
						GitHub
					</a>
				</nav>
			</div>

			<div class="mt-6 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t border-rule pt-4 font-mono text-xs text-dim">
				<span>Kelva · Zero hydration, native server code</span>
				<a href="https://github.com/devtoit/kelva" target="_blank" rel="noreferrer" class="text-dim no-underline transition hover:text-ink">
					github.com/devtoit/kelva
				</a>
			</div>
		</div>
	</footer>
);

export default SiteFooter;
