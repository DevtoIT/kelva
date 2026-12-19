import type { Component, Signal } from '@kelva/core';

import { lazy$, onMountClient, signal } from '@kelva/core';

interface SearchEntry {
	readonly to: string;
	readonly title: string;
	readonly section: string;
	readonly description: string;
	readonly headings: readonly string[];
	readonly excerpt: string;
}

const RESULT_ACTIVE_CLASS = 'block border-l-2 border-accent bg-accent-tint px-3.5 py-2.5 no-underline transition';
const RESULT_INACTIVE_CLASS = 'block border-l-2 border-transparent px-3.5 py-2.5 no-underline transition hover:bg-th';

let cachedEntries: SearchEntry[] | null = null;
let loadPromise: Promise<SearchEntry[]> | null = null;
let lastTrigger: HTMLElement | null = null;

function loadSearchIndex(): Promise<SearchEntry[]> {
	if (cachedEntries) {
		return Promise.resolve(cachedEntries);
	}
	if (!loadPromise) {
		loadPromise = fetch('/docs-search.json')
			.then((res) => {
				if (!res.ok) {
					throw new Error(`Failed to load search index: ${res.status}`);
				}
				return res.json() as Promise<SearchEntry[]>;
			})
			.then((data) => {
				cachedEntries = Array.isArray(data) ? data : [];
				return cachedEntries;
			})
			.catch(() => {
				loadPromise = null;
				return [];
			});
	}
	return loadPromise;
}

function scoreEntry(entry: SearchEntry, terms: readonly string[]): number {
	const title = entry.title.toLowerCase();
	const section = entry.section.toLowerCase();
	const description = entry.description.toLowerCase();
	const headings = entry.headings.join(' ').toLowerCase();
	const excerpt = entry.excerpt.toLowerCase();

	let total = 0;
	for (const term of terms) {
		let matched = 0;
		if (title.includes(term)) {
			matched += title.startsWith(term) ? 14 : 10;
		}
		if (headings.includes(term)) {
			matched += 6;
		}
		if (section.includes(term)) {
			matched += 4;
		}
		if (description.includes(term)) {
			matched += 3;
		}
		if (excerpt.includes(term)) {
			matched += 1;
		}
		if (matched === 0) {
			return 0;
		}
		total += matched;
	}
	return total;
}

function setActiveResult(list: HTMLElement, input: HTMLInputElement | null, activeIndex: number): void {
	let activeId = '';
	for (const link of list.querySelectorAll<HTMLAnchorElement>('[data-search-index]')) {
		const isActive = Number(link.dataset.searchIndex) === activeIndex;
		link.className = isActive ? RESULT_ACTIVE_CLASS : RESULT_INACTIVE_CLASS;
		link.setAttribute('aria-selected', isActive ? 'true' : 'false');
		if (isActive) {
			activeId = link.id;
			link.scrollIntoView({ block: 'nearest' });
		}
	}
	if (input) {
		if (activeId) {
			input.setAttribute('aria-activedescendant', activeId);
		} else {
			input.removeAttribute('aria-activedescendant');
		}
	}
}

function renderResults(entries: readonly SearchEntry[], query: string, activeIndex: number): number {
	const list = document.querySelector<HTMLElement>('[data-search-results]');
	const empty = document.querySelector<HTMLElement>('[data-search-empty]');
	const input = document.querySelector<HTMLInputElement>('[data-search-input]');
	if (!list || !empty) {
		return 0;
	}

	const terms = query
		.trim()
		.toLowerCase()
		.split(/\s+/)
		.filter((t) => t.length > 0);

	const matches: SearchEntry[] =
		terms.length === 0
			? entries.slice(0, 8)
			: entries
					.map((entry) => ({ entry, score: scoreEntry(entry, terms) }))
					.filter((item) => item.score > 0)
					.sort((a, b) => b.score - a.score)
					.slice(0, 12)
					.map((item) => item.entry);

	const clamped = matches.length === 0 ? -1 : Math.max(0, Math.min(activeIndex, matches.length - 1));
	const frag = document.createDocumentFragment();

	matches.forEach((entry, idx) => {
		const a = document.createElement('a');
		a.id = `docs-search-option-${idx}`;
		a.setAttribute('role', 'option');
		a.setAttribute('aria-selected', idx === clamped ? 'true' : 'false');
		a.href = entry.to;
		a.dataset.kvLink = '1';
		a.dataset.kvPrefetch = 'hover';
		a.dataset.searchIndex = String(idx);
		a.className = idx === clamped ? RESULT_ACTIVE_CLASS : RESULT_INACTIVE_CLASS;

		const top = document.createElement('div');
		top.className = 'flex items-baseline justify-between gap-3';

		const title = document.createElement('span');
		title.className = 'text-sm font-semibold text-ink';
		title.textContent = entry.title;

		const section = document.createElement('span');
		section.className = 'shrink-0 font-mono text-[0.6875rem] uppercase tracking-[0.06em] text-dim';
		section.textContent = entry.section;

		top.append(title, section);
		a.appendChild(top);

		const sub = entry.description || entry.excerpt;
		if (sub) {
			const desc = document.createElement('p');
			desc.className = 'mt-0.5 mb-0 line-clamp-1 text-xs text-dim';
			desc.textContent = sub;
			a.appendChild(desc);
		}

		frag.appendChild(a);
	});

	list.replaceChildren(frag);
	empty.hidden = matches.length > 0;
	if (input) {
		if (clamped >= 0) {
			input.setAttribute('aria-activedescendant', `docs-search-option-${clamped}`);
		} else {
			input.removeAttribute('aria-activedescendant');
		}
	}
	return matches.length;
}

function openSearch(open: Signal<boolean>, activeIndex: Signal<number>): void {
	lastTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : document.querySelector<HTMLElement>('[data-search-trigger]');
	open.value = true;
	activeIndex.value = 0;
	const input = document.querySelector<HTMLInputElement>('[data-search-input]');
	if (input) {
		input.value = '';
		input.focus();
	}
	loadSearchIndex().then((entries) => {
		if (!open.value) {
			return;
		}
		const currentInput = document.querySelector<HTMLInputElement>('[data-search-input]');
		renderResults(entries, currentInput?.value ?? '', 0);
		currentInput?.focus();
	});
}

function closeSearch(open: Signal<boolean>, restoreFocus: boolean): void {
	open.value = false;
	if (restoreFocus) {
		const target = lastTrigger?.isConnected ? lastTrigger : document.querySelector<HTMLElement>('[data-search-trigger]');
		target?.focus();
	}
	lastTrigger = null;
}

export const DocsSearch: Component = () => {
	const open = signal(false);
	const activeIndex = signal(0);

	onMountClient(
		() => {
			const kbd = document.querySelector<HTMLElement>('[data-search-kbd]');
			if (kbd) {
				const isMac = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent);
				kbd.textContent = isMac ? '⌘K' : 'Ctrl K';
			}

			const onKeyDown = (event: KeyboardEvent) => {
				if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
					event.preventDefault();
					if (open.value) {
						closeSearch(open, true);
					} else {
						openSearch(open, activeIndex);
					}
					return;
				}
				if (event.key === 'Escape' && open.value) {
					event.preventDefault();
					closeSearch(open, true);
				}
			};
			window.addEventListener('keydown', onKeyDown);
			return () => {
				window.removeEventListener('keydown', onKeyDown);
			};
		},
		{ trigger: 'idle' },
	);

	return (
		<>
			<button
				type="button"
				data-search-trigger
				aria-label="Search documentation"
				class="inline-flex h-11 cursor-pointer items-center gap-2 border border-rule bg-paper px-2.5 text-xs font-medium text-dim transition hover:border-ink hover:bg-th hover:text-ink sm:h-9"
				onClick$={lazy$(() => {
					openSearch(open, activeIndex);
				})}>
				<svg viewBox="0 0 20 20" fill="none" aria-hidden="true" class="size-4 stroke-current">
					<circle cx="9" cy="9" r="5.5" stroke-width="1.6" />
					<path d="M13.2 13.2 17 17" stroke-width="1.6" stroke-linecap="round" />
				</svg>
				<span class="hidden sm:inline">Search</span>
				<kbd data-search-kbd class="hidden border border-rule bg-th px-1.5 py-0.5 font-mono text-[0.6875rem] leading-none text-dim md:inline">
					⌘K
				</kbd>
			</button>

			<div
				role="dialog"
				aria-modal="true"
				aria-label="Search documentation"
				hidden={!open.value}
				class="fixed inset-0 z-50 flex items-start justify-center bg-black/50 px-4 pt-16 sm:pt-24"
				onClick$={lazy$((event: MouseEvent) => {
					if (event.target === event.currentTarget) {
						closeSearch(open, true);
					}
				})}>
				<div class="w-full max-w-[580px] border-2 border-ink bg-paper shadow-[0_24px_48px_-16px_var(--shadow)]">
					<div class="flex items-center gap-2.5 border-b border-ink px-3.5 py-2.5">
						<svg viewBox="0 0 20 20" fill="none" aria-hidden="true" class="size-4 shrink-0 stroke-dim">
							<circle cx="9" cy="9" r="5.5" stroke-width="1.6" />
							<path d="M13.2 13.2 17 17" stroke-width="1.6" stroke-linecap="round" />
						</svg>
						<input
							data-search-input
							type="search"
							role="combobox"
							aria-label="Search documentation"
							aria-autocomplete="list"
							aria-controls="docs-search-results"
							aria-expanded={open.value ? 'true' : 'false'}
							placeholder="Search docs..."
							autoComplete="off"
							class="min-w-0 flex-1 bg-transparent text-sm text-ink placeholder:text-dim focus:outline-none"
							onInput$={lazy$((event: Event) => {
								const query = (event.target as HTMLInputElement).value;
								activeIndex.value = 0;
								loadSearchIndex().then((entries) => {
									renderResults(entries, query, 0);
								});
							})}
							onKeyDown$={lazy$((event: KeyboardEvent) => {
								const input = event.target as HTMLInputElement;
								const list = document.querySelector<HTMLElement>('[data-search-results]');
								const count = list ? list.children.length : 0;
								if (event.key === 'Escape') {
									event.preventDefault();
									closeSearch(open, true);
									return;
								}
								if (!list || count === 0) {
									return;
								}
								if (event.key === 'ArrowDown') {
									event.preventDefault();
									const next = (activeIndex.value + 1) % count;
									activeIndex.value = next;
									setActiveResult(list, input, next);
								} else if (event.key === 'ArrowUp') {
									event.preventDefault();
									const next = (activeIndex.value - 1 + count) % count;
									activeIndex.value = next;
									setActiveResult(list, input, next);
								} else if (event.key === 'Enter') {
									const link = list.querySelector<HTMLAnchorElement>(`[data-search-index="${activeIndex.value}"]`);
									if (link) {
										event.preventDefault();
										closeSearch(open, false);
										link.click();
									}
								}
							})}
						/>
						<button
							type="button"
							class="cursor-pointer border border-rule px-2 py-0.5 font-mono text-[0.6875rem] uppercase text-dim transition hover:border-ink hover:text-ink"
							onClick$={lazy$(() => {
								closeSearch(open, true);
							})}>
							Esc
						</button>
					</div>

					<div class="max-h-[60vh] overflow-y-auto py-1.5">
						<div
							id="docs-search-results"
							role="listbox"
							aria-label="Search results"
							data-search-results
							class="divide-y divide-rule-subtle"
							onClick$={lazy$((event: MouseEvent) => {
								if ((event.target as Element | null)?.closest('a')) {
									closeSearch(open, false);
								}
							})}
						/>
						<p data-search-empty hidden class="m-0 px-4 py-6 text-center text-sm text-dim">
							No matching documentation pages.
						</p>
					</div>

					<div class="flex items-center justify-between border-t border-rule bg-th px-3.5 py-2 font-mono text-[0.6875rem] text-dim">
						<span>↑↓ Navigate · ↵ Open · Esc Close</span>
						<span>kelva docs</span>
					</div>
				</div>
			</div>
		</>
	);
};

export default DocsSearch;
