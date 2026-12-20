import type { Component } from '@kelva/core';

import { onMountClient } from '@kelva/core';
import { Slot } from '@kelva/router';

import { CHANGELOG_RELEASES } from '~/components/docs/docs-toc.gen';
import { Sheet } from '~/components/Sheet';

import '../../prose.css';
import '../../changelog.css';

const DESKTOP_BASE = 'flex items-center justify-between gap-2 border-l-2 px-2.5 py-1.5 text-sm no-underline transition';
const DESKTOP_ACTIVE = `${DESKTOP_BASE} border-accent bg-accent-tint font-semibold text-ink`;
const DESKTOP_INACTIVE = `${DESKTOP_BASE} border-transparent text-body hover:bg-th hover:text-accent`;

const MOBILE_BASE = 'inline-flex min-h-11 shrink-0 items-center border px-3 py-1.5 font-mono text-xs font-medium no-underline transition';
const MOBILE_ACTIVE = `${MOBILE_BASE} border-accent bg-accent-tint text-ink`;
const MOBILE_INACTIVE = `${MOBILE_BASE} border-rule bg-paper text-dim hover:border-ink hover:text-ink`;

export const ChangelogLayout: Component = () => {
	onMountClient(
		() => {
			const article = document.querySelector<HTMLElement>('[data-changelog-article]');
			if (article) {
				for (const heading of article.querySelectorAll<HTMLHeadingElement>('h3')) {
					const type = heading.textContent?.trim().toLowerCase();
					if (type) {
						heading.dataset.changeType = type;
					}
				}
			}

			const desktopList = document.querySelector<HTMLUListElement>('[data-changelog-nav]');
			const mobileList = document.querySelector<HTMLUListElement>('[data-changelog-mobile-nav]');

			if (!desktopList || !mobileList) {
				return;
			}

			const desktopLinks = new Map<string, HTMLAnchorElement>();
			for (const link of desktopList.querySelectorAll<HTMLAnchorElement>('a[href^="#"]')) {
				const id = link.getAttribute('href')?.slice(1);
				if (id) {
					desktopLinks.set(id, link);
				}
			}

			const mobileLinks = new Map<string, HTMLAnchorElement>();
			for (const link of mobileList.querySelectorAll<HTMLAnchorElement>('a[href^="#"]')) {
				const id = link.getAttribute('href')?.slice(1);
				if (id) {
					mobileLinks.set(id, link);
				}
			}

			const items: Array<{ id: string; heading: HTMLElement; desktopLink?: HTMLAnchorElement; mobileLink?: HTMLAnchorElement }> = [];
			const itemById = new Map<string, (typeof items)[number]>();
			for (const [id, desktopLink] of desktopLinks) {
				const heading = document.getElementById(id);
				if (!heading) {
					continue;
				}
				const item = { id, heading, desktopLink, mobileLink: mobileLinks.get(id) };
				items.push(item);
				itemById.set(id, item);
			}

			if (items.length === 0) {
				return;
			}

			let currentActiveId = '';
			const setActive = (activeId: string) => {
				if (!activeId || activeId === currentActiveId) {
					return;
				}
				currentActiveId = activeId;
				for (const item of items) {
					const isActive = item.id === activeId;
					if (item.desktopLink) {
						item.desktopLink.className = isActive ? DESKTOP_ACTIVE : DESKTOP_INACTIVE;
						if (isActive) {
							item.desktopLink.setAttribute('aria-current', 'location');
						} else {
							item.desktopLink.removeAttribute('aria-current');
						}
					}
					if (item.mobileLink) {
						item.mobileLink.className = isActive ? MOBILE_ACTIVE : MOBILE_INACTIVE;
						if (isActive) {
							item.mobileLink.setAttribute('aria-current', 'location');
						} else {
							item.mobileLink.removeAttribute('aria-current');
						}
					}
				}
			};

			const onNavClick = (event: MouseEvent) => {
				const link = (event.target as Element | null)?.closest<HTMLAnchorElement>('a[href^="#"]');
				const id = link?.getAttribute('href')?.slice(1);
				const target = id ? itemById.get(id) : undefined;
				if (!target) {
					return;
				}
				event.preventDefault();
				setActive(target.id);
				const prefersReducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
				target.heading.scrollIntoView({ behavior: prefersReducedMotion ? 'auto' : 'smooth', block: 'start' });
				window.history.replaceState(null, '', `#${target.id}`);
			};

			desktopList.addEventListener('click', onNavClick);
			mobileList.addEventListener('click', onNavClick);

			const visible = new Set<string>();
			const observer = new IntersectionObserver(
				(entries) => {
					for (const entry of entries) {
						if (entry.isIntersecting) {
							visible.add(entry.target.id);
						} else {
							visible.delete(entry.target.id);
						}
					}
					for (const item of items) {
						if (visible.has(item.id)) {
							setActive(item.id);
							break;
						}
					}
				},
				{ rootMargin: '-80px 0px -65% 0px', threshold: 0 },
			);

			for (const item of items) {
				observer.observe(item.heading);
			}

			const initialHash = window.location.hash.replace(/^#/, '');
			setActive(itemById.has(initialHash) ? initialHash : (items[0]?.id ?? ''));

			return () => {
				observer.disconnect();
				desktopList.removeEventListener('click', onNavClick);
				mobileList.removeEventListener('click', onNavClick);
			};
		},
		{ trigger: 'idle' },
	);

	return (
		<Sheet ariaLabel="Changelog" headerLeft="Kelva · Changelog" headerRight="Releases across compiler, plugins, and runtime" flush>
			<div class="grid grid-cols-1 items-start lg:grid-cols-[230px_minmax(0,1fr)]">
				<div class="border-b border-rule px-4 py-2 lg:hidden">
					<nav aria-label="Release versions">
						<ul data-changelog-mobile-nav class="flex items-center gap-2 overflow-x-auto">
							{CHANGELOG_RELEASES.map((release) => (
								<li key={release.id}>
									<a href={`#${release.id}`} class={MOBILE_INACTIVE}>
										{release.label}
									</a>
								</li>
							))}
						</ul>
					</nav>
				</div>

				<aside class="hidden border-r border-rule px-5 py-6 lg:sticky lg:top-14 lg:block">
					<nav aria-label="Release versions">
						<p class="mb-2 text-[0.7rem] font-semibold uppercase tracking-[0.1em] text-dim">Releases</p>
						<ul data-changelog-nav class="space-y-0.5">
							{CHANGELOG_RELEASES.map((release) => (
								<li key={release.id}>
									<a href={`#${release.id}`} class={DESKTOP_INACTIVE}>
										<span class="truncate font-mono text-xs">{release.label}</span>
										{release.date !== '' ? <span class="shrink-0 font-mono text-[11px] text-dim">{release.date}</span> : null}
									</a>
								</li>
							))}
						</ul>
					</nav>
				</aside>

				<article data-changelog-article class="datasheet-prose changelog-prose min-w-0 px-4.5 pt-6 pb-9 md:px-10 md:pt-7 md:pb-11">
					<Slot />
				</article>
			</div>
		</Sheet>
	);
};

export default ChangelogLayout;
