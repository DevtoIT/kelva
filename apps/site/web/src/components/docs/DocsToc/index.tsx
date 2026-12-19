import type { Component } from '@kelva/core';

import { onMountClient } from '@kelva/core';

import { DOCS_TOC_PAGES, DOCS_TOC_PATHS } from '~/components/docs/docs-toc.gen';

export interface DocsTocProps {
	pathname: string;
}

const TOC_H2_CLASS = 'block py-1 text-[0.8125rem] leading-snug text-dim no-underline transition hover:text-accent';
const TOC_H3_CLASS = 'block py-1 pl-3 text-xs leading-snug text-dim no-underline transition hover:text-accent';

export const DocsToc: Component<DocsTocProps> = (props) => {
	onMountClient(
		() => {
			const aside = document.querySelector<HTMLElement>('[data-docs-toc]');
			const list = document.querySelector<HTMLUListElement>('[data-docs-toc-list]');
			if (!aside || !list) {
				return;
			}

			let io: IntersectionObserver | null = null;
			let syncedPathname = '';

			const attachScrollspy = () => {
				if (io) {
					io.disconnect();
					io = null;
				}
				const links = Array.from(list.querySelectorAll<HTMLAnchorElement>('a[href^="#"]'));
				if (links.length === 0) {
					return;
				}

				const linkById = new Map<string, HTMLAnchorElement>();
				const targets: HTMLElement[] = [];
				for (const link of links) {
					const id = link.getAttribute('href')?.slice(1) ?? '';
					if (!id) {
						continue;
					}
					linkById.set(id, link);
					const el = document.getElementById(id);
					if (el) {
						targets.push(el);
					}
				}
				if (targets.length === 0) {
					return;
				}

				let activeId = '';
				const setActive = (id: string) => {
					if (!id || id === activeId) {
						return;
					}
					activeId = id;
					for (const [linkId, link] of linkById) {
						if (linkId === id) {
							link.dataset.active = 'true';
							link.setAttribute('aria-current', 'location');
						} else {
							delete link.dataset.active;
							link.removeAttribute('aria-current');
						}
					}
				};

				const visible = new Set<string>();
				io = new IntersectionObserver(
					(entries) => {
						for (const entry of entries) {
							if (entry.isIntersecting) {
								visible.add(entry.target.id);
							} else {
								visible.delete(entry.target.id);
							}
						}
						for (const el of targets) {
							if (visible.has(el.id)) {
								setActive(el.id);
								break;
							}
						}
					},
					{ rootMargin: '-80px 0px -65% 0px', threshold: 0 },
				);

				for (const el of targets) {
					io.observe(el);
				}

				const hash = window.location.hash.replace(/^#/, '');
				setActive(linkById.has(hash) ? hash : (targets[0]?.id ?? ''));
			};

			const syncForRoute = () => {
				const pathname = window.location.pathname.replace(/\/+$/, '') || '/';
				if (pathname === syncedPathname) {
					return;
				}
				syncedPathname = pathname;
				const page = DOCS_TOC_PAGES.find((p) => p.to === pathname);
				const headings = page?.headings ?? [];
				aside.hidden = headings.length === 0;
				if (aside.dataset.pathname !== pathname) {
					aside.dataset.pathname = pathname;
					const frag = document.createDocumentFragment();
					for (const heading of headings) {
						const li = document.createElement('li');
						const a = document.createElement('a');
						a.href = `#${heading.id}`;
						a.className = heading.level === 3 ? TOC_H3_CLASS : TOC_H2_CLASS;
						a.textContent = heading.text;
						li.appendChild(a);
						frag.appendChild(li);
					}
					list.replaceChildren(frag);
				}
				attachScrollspy();
			};

			const scheduleSync = () => {
				queueMicrotask(syncForRoute);
			};

			syncForRoute();
			window.addEventListener('kelva:navigate', scheduleSync);
			window.addEventListener('popstate', scheduleSync);

			return () => {
				if (io) {
					io.disconnect();
				}
				window.removeEventListener('kelva:navigate', scheduleSync);
				window.removeEventListener('popstate', scheduleSync);
			};
		},
		{ trigger: 'idle' },
	);

	return (
		<aside
			data-docs-toc
			data-pathname={props.pathname}
			aria-label="On this page"
			hidden={!DOCS_TOC_PATHS.includes(props.pathname)}
			class="hidden border-l border-rule px-4.5 py-6 xl:sticky xl:top-14 xl:max-h-[calc(100vh-3.5rem)] xl:overflow-y-auto xl:block">
			<p class="mb-2 text-[0.7rem] font-semibold uppercase tracking-[0.1em] text-dim">On this page</p>
			<ul data-docs-toc-list class="space-y-0.5">
				{DOCS_TOC_PAGES.map((page) =>
					page.to === props.pathname
						? page.headings.map((heading) => (
								<li key={heading.id}>
									<a href={`#${heading.id}`} class={heading.level === 3 ? TOC_H3_CLASS : TOC_H2_CLASS}>
										{heading.text}
									</a>
								</li>
							))
						: null,
				)}
			</ul>
		</aside>
	);
};

export default DocsToc;
