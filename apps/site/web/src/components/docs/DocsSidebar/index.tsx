import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';
import { Link } from '@kelva/router';

import { DOCS_NAV } from '~/components/docs/nav';

const DOCS_LINK_CLASS = 'flex min-h-11 items-center border-l-2 border-transparent px-2.5 py-1.5 text-sm text-body no-underline transition hover:bg-th hover:text-accent lg:min-h-0';
const DOCS_LINK_ACTIVE_CLASS = 'border-accent! bg-accent-tint font-semibold text-ink!';

export const DocsSidebar: Component = () => {
	const menuOpen = signal(false);

	return (
		<aside
			data-open={menuOpen.value}
			class="group/docs-nav border-b border-rule lg:sticky lg:top-14 lg:max-h-[calc(100vh-3.5rem)] lg:overflow-y-auto lg:border-r lg:border-b-0 lg:px-5 lg:py-6">
			<div class="flex items-center justify-between px-4 py-1.5 lg:hidden">
				<button
					type="button"
					aria-expanded={menuOpen.value ? 'true' : 'false'}
					aria-controls="docs-nav"
					class="inline-flex min-h-11 cursor-pointer items-center gap-2 border border-rule px-3 py-2 text-xs font-semibold uppercase tracking-[0.07em] text-ink transition hover:border-ink hover:bg-th"
					onClick$={lazy$(() => {
						menuOpen.value = !menuOpen.value;
					})}>
					<svg viewBox="0 0 16 16" fill="none" aria-hidden="true" class="size-4 stroke-current">
						<path d="M2.5 4h11M2.5 8h11M2.5 12h11" stroke-width="1.5" stroke-linecap="round" />
					</svg>
					<span class="group-data-[open]/docs-nav:hidden">Docs menu</span>
					<span class="hidden group-data-[open]/docs-nav:inline">Close menu</span>
				</button>
			</div>

			<nav
				id="docs-nav"
				aria-label="Documentation sections"
				class="hidden border-t border-rule px-4 py-4 group-data-[open]/docs-nav:block lg:block lg:border-t-0 lg:p-0"
				onClick$={lazy$((event: MouseEvent) => {
					if ((event.target as Element | null)?.closest('a')) {
						menuOpen.value = false;
					}
				})}>
				{DOCS_NAV.map((group, idx) => (
					<div key={group.label} class={idx > 0 ? 'mt-5' : undefined}>
						<p class="mb-1.5 text-[0.7rem] font-semibold uppercase tracking-[0.1em] text-dim">{group.label}</p>
						{group.items.length > 0 ? (
							<ul class="space-y-0.5">
								{group.items.map((item) => (
									<li key={item.to}>
										<Link to={item.to} exact={item.exact} prefetch="hover" class={DOCS_LINK_CLASS} activeClass={DOCS_LINK_ACTIVE_CLASS}>
											{item.title}
										</Link>
									</li>
								))}
							</ul>
						) : null}
						{group.groups.length > 0 ? (
							<div class="mt-2 space-y-3 border-l border-rule pl-2.5">
								{group.groups.map((sub) => (
									<div key={sub.label}>
										<p class="mb-1 font-mono text-[0.6875rem] font-semibold uppercase tracking-[0.08em] text-ink">{sub.label}</p>
										<ul class="space-y-0.5">
											{sub.items.map((item) => (
												<li key={item.to}>
													<Link to={item.to} exact={item.exact} prefetch="hover" class={DOCS_LINK_CLASS} activeClass={DOCS_LINK_ACTIVE_CLASS}>
														{item.title}
													</Link>
												</li>
											))}
										</ul>
									</div>
								))}
							</div>
						) : null}
					</div>
				))}
			</nav>
		</aside>
	);
};

export default DocsSidebar;
