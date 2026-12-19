import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';

const TAB_BASE =
	'flex-1 cursor-pointer border-r border-rule py-2 font-mono text-xs font-medium text-dim transition last:border-r-0 hover:text-ink aria-[selected=true]:bg-ink aria-[selected=true]:text-paper';

const copyTimers = new WeakMap<HTMLElement, ReturnType<typeof setTimeout>>();

export const QuickstartBox: Component = () => {
	const pm = signal('pnpm');
	const cmd = signal('pnpm create kelva my-app');
	const copied = signal(false);

	return (
		<div class="w-full max-w-[500px] border-[1.5px] border-ink bg-paper">
			<div
				class="flex border-b border-ink"
				role="tablist"
				aria-label="Package manager"
				onKeyDown$={lazy$((event: KeyboardEvent) => {
					const tablist = event.currentTarget as HTMLElement | null;
					if (!tablist) {
						return;
					}
					const tabs = Array.from(tablist.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
					const current = tabs.indexOf(event.target as HTMLButtonElement);
					if (current === -1) {
						return;
					}
					let next = -1;
					if (event.key === 'ArrowRight') {
						next = (current + 1) % tabs.length;
					} else if (event.key === 'ArrowLeft') {
						next = (current - 1 + tabs.length) % tabs.length;
					} else if (event.key === 'Home') {
						next = 0;
					} else if (event.key === 'End') {
						next = tabs.length - 1;
					}
					if (next !== -1) {
						event.preventDefault();
						tabs[next]?.focus();
						tabs[next]?.click();
					}
				})}>
				<button
					type="button"
					role="tab"
					aria-controls="quickstart-panel"
					aria-selected={pm.value === 'pnpm' ? 'true' : 'false'}
					tabIndex={pm.value === 'pnpm' ? 0 : -1}
					class={TAB_BASE}
					onClick$={lazy$(() => {
						pm.value = 'pnpm';
						cmd.value = 'pnpm create kelva my-app';
					})}>
					pnpm
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="quickstart-panel"
					aria-selected={pm.value === 'npm' ? 'true' : 'false'}
					tabIndex={pm.value === 'npm' ? 0 : -1}
					class={TAB_BASE}
					onClick$={lazy$(() => {
						pm.value = 'npm';
						cmd.value = 'npm create kelva@latest my-app';
					})}>
					npm
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="quickstart-panel"
					aria-selected={pm.value === 'yarn' ? 'true' : 'false'}
					tabIndex={pm.value === 'yarn' ? 0 : -1}
					class={TAB_BASE}
					onClick$={lazy$(() => {
						pm.value = 'yarn';
						cmd.value = 'yarn create kelva my-app';
					})}>
					yarn
				</button>
				<button
					type="button"
					role="tab"
					aria-controls="quickstart-panel"
					aria-selected={pm.value === 'bun' ? 'true' : 'false'}
					tabIndex={pm.value === 'bun' ? 0 : -1}
					class={TAB_BASE}
					onClick$={lazy$(() => {
						pm.value = 'bun';
						cmd.value = 'bun create kelva my-app';
					})}>
					bun
				</button>
			</div>
			<div id="quickstart-panel" role="tabpanel" class="flex items-stretch">
				<code class="min-w-0 flex-1 overflow-x-auto px-3.5 py-3 font-mono text-sm leading-tight whitespace-nowrap text-ink">
					<span aria-hidden="true" class="mr-2 text-accent select-none">
						$
					</span>
					<span>{cmd}</span>
				</code>
				<button
					type="button"
					data-copied={copied.value ? 'true' : undefined}
					class="min-w-[84px] cursor-pointer border-l border-ink px-3.5 text-xs font-semibold uppercase tracking-[0.09em] text-ink transition hover:bg-th data-[copied=true]:bg-accent data-[copied=true]:text-accent-ink"
					onClick$={lazy$((event: MouseEvent) => {
						const btn = event.currentTarget as HTMLElement | null;
						const text = cmd.value;
						if (!navigator.clipboard) {
							return;
						}
						navigator.clipboard
							.writeText(text)
							.then(() => {
								copied.value = true;
								if (btn) {
									const prev = copyTimers.get(btn);
									if (prev !== undefined) {
										clearTimeout(prev);
									}
									copyTimers.set(
										btn,
										setTimeout(() => {
											copied.value = false;
											copyTimers.delete(btn);
										}, 1400),
									);
								}
							})
							.catch(() => {});
					})}>
					{copied.value ? 'Copied' : 'Copy'}
				</button>
			</div>
		</div>
	);
};

export default QuickstartBox;
