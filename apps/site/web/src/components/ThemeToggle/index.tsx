import type { Component } from '@kelva/core';

import { lazy$ } from '@kelva/core';

export const ThemeToggle: Component = () => (
	<button
		type="button"
		class="relative inline-flex size-11 cursor-pointer items-center justify-center border border-rule text-ink transition hover:border-ink hover:bg-th sm:size-9"
		title="Toggle light and dark theme"
		onClick$={lazy$(() => {
			const root = document.documentElement;
			const isDark = root.dataset.theme === 'dark' || (root.dataset.theme !== 'light' && window.matchMedia('(prefers-color-scheme: dark)').matches);
			const next = isDark ? 'light' : 'dark';
			root.dataset.theme = next;
			const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
			if (meta) {
				meta.content = next === 'dark' ? '#131519' : '#ffffff';
			}
			try {
				localStorage.setItem('kelva-theme', next);
			} catch {}
		})}>
		<span class="dark:hidden">
			<svg viewBox="0 0 20 20" fill="none" aria-hidden="true" class="size-4.5 stroke-current">
				<path stroke-width="1.6" d="M12.5 10a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z" />
				<path
					stroke-width="1.6"
					stroke-linecap="round"
					d="M10 5.5v-1M13.182 6.818l.707-.707M14.5 10h1M13.182 13.182l.707.707M10 15.5v-1M6.11 13.889l.708-.707M4.5 10h1M6.11 6.111l.708.707"
				/>
			</svg>
		</span>
		<span class="hidden dark:inline">
			<svg viewBox="0 0 20 20" fill="none" aria-hidden="true" class="size-4.5 stroke-current">
				<path stroke-width="1.6" d="M15.224 11.724a5.5 5.5 0 0 1-6.949-6.949 5.5 5.5 0 1 0 6.949 6.949Z" />
			</svg>
		</span>
		<span class="sr-only dark:hidden">Switch to dark theme</span>
		<span class="sr-only hidden dark:inline">Switch to light theme</span>
	</button>
);

export default ThemeToggle;
