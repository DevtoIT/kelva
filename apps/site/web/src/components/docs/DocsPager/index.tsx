import type { Component } from '@kelva/core';

import { onMountClient } from '@kelva/core';
import { Link } from '@kelva/router';

import { DOCS_PAGER_ENTRIES, DOCS_PAGER_PATHS } from '~/components/docs/docs-toc.gen';

export interface DocsPagerProps {
	pathname: string;
}

const PAGER_PREV_CLASS = 'block border border-ink p-3.5 no-underline transition hover:border-accent hover:bg-th';
const PAGER_NEXT_CLASS = 'block border border-ink p-3.5 text-right no-underline transition hover:border-accent hover:bg-th';
const PAGER_EYEBROW_CLASS = 'mb-1 block text-[0.6875rem] font-semibold uppercase tracking-[0.08em] text-dim';

function createPagerLink(to: string, label: string, title: string, alignRight: boolean): HTMLAnchorElement {
	const link = document.createElement('a');
	link.href = to;
	link.dataset.kvLink = '1';
	link.dataset.kvPrefetch = 'hover';
	link.className = alignRight ? PAGER_NEXT_CLASS : PAGER_PREV_CLASS;

	const eyebrow = document.createElement('span');
	eyebrow.className = PAGER_EYEBROW_CLASS;
	eyebrow.textContent = label;

	const heading = document.createElement('span');
	heading.className = 'font-semibold text-ink';
	heading.textContent = title;

	link.append(eyebrow, heading);
	return link;
}

export const DocsPager: Component<DocsPagerProps> = (props) => {
	onMountClient(
		() => {
			const container = document.querySelector<HTMLElement>('[data-docs-pager]');
			if (!container) {
				return;
			}

			const sync = () => {
				const pathname = window.location.pathname.replace(/\/+$/, '') || '/';
				if (container.dataset.pathname === pathname) {
					return;
				}
				container.dataset.pathname = pathname;
				const entry = DOCS_PAGER_ENTRIES.find((item) => item.to === pathname);
				container.replaceChildren();
				if (!entry || (!entry.prevTo && !entry.nextTo)) {
					container.hidden = true;
					return;
				}
				container.hidden = false;
				container.append(
					entry.prevTo ? createPagerLink(entry.prevTo, '\u2190 Previous', entry.prevTitle, false) : document.createElement('div'),
					entry.nextTo ? createPagerLink(entry.nextTo, 'Next \u2192', entry.nextTitle, true) : document.createElement('div'),
				);
			};

			const scheduleSync = () => {
				queueMicrotask(sync);
			};

			sync();
			window.addEventListener('kelva:navigate', scheduleSync);
			window.addEventListener('popstate', scheduleSync);

			return () => {
				window.removeEventListener('kelva:navigate', scheduleSync);
				window.removeEventListener('popstate', scheduleSync);
			};
		},
		{ trigger: 'visible' },
	);

	return (
		<nav
			data-docs-pager
			data-pathname={props.pathname}
			aria-label="Pagination"
			hidden={!DOCS_PAGER_PATHS.includes(props.pathname)}
			class="mt-10 grid grid-cols-1 gap-3.5 border-t-2 border-ink pt-5 sm:grid-cols-2">
			{DOCS_PAGER_ENTRIES.map((entry) =>
				entry.to === props.pathname ? (
					<>
						{entry.prevTo !== '' ? (
							<Link to={entry.prevTo} prefetch="hover" class={PAGER_PREV_CLASS}>
								<span class={PAGER_EYEBROW_CLASS}>{'\u2190 Previous'}</span>
								<span class="font-semibold text-ink">{entry.prevTitle}</span>
							</Link>
						) : (
							<div />
						)}
						{entry.nextTo !== '' ? (
							<Link to={entry.nextTo} prefetch="hover" class={PAGER_NEXT_CLASS}>
								<span class={PAGER_EYEBROW_CLASS}>{'Next \u2192'}</span>
								<span class="font-semibold text-ink">{entry.nextTitle}</span>
							</Link>
						) : (
							<div />
						)}
					</>
				) : null,
			)}
		</nav>
	);
};

export default DocsPager;
