import type { Component, KelvaNode } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';

export interface CodeTabsProps {
	labels: readonly string[];
	children?: KelvaNode;
}

export interface CodeTabProps {
	children?: KelvaNode;
}

const TAB_BTN_CLASS =
	'cursor-pointer border-r border-rule px-3.5 py-2 font-mono text-xs font-semibold text-dim transition last:border-r-0 hover:bg-paper hover:text-ink aria-[selected=true]:bg-paper aria-[selected=true]:text-ink aria-[selected=true]:shadow-[inset_0_-2px_0_var(--accent)]';

export const CodeTabs: Component<CodeTabsProps> = (props) => {
	const active = signal(0);

	return (
		<div data-code-tabs data-active={active.value} class="my-4 border-[1.5px] border-ink bg-code">
			<div
				role="tablist"
				class="flex flex-wrap border-b border-ink bg-th"
				onClick$={lazy$((event: MouseEvent) => {
					const tablist = event.currentTarget as HTMLElement | null;
					const btn = (event.target as Element | null)?.closest<HTMLElement>('[data-tab-index]');
					if (!tablist || !btn) {
						return;
					}
					const idx = Number(btn.dataset.tabIndex);
					if (Number.isNaN(idx)) {
						return;
					}
					active.value = idx;
					for (const tab of tablist.querySelectorAll<HTMLElement>('[role="tab"]')) {
						const selected = tab === btn;
						tab.setAttribute('aria-selected', selected ? 'true' : 'false');
						tab.tabIndex = selected ? 0 : -1;
					}
				})}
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
				{props.labels.map((label, idx) => (
					<button
						key={label}
						type="button"
						role="tab"
						data-tab-index={idx}
						aria-controls={`code-tabs-panels-${props.labels.length}`}
						aria-selected={idx === 0 ? 'true' : 'false'}
						tabIndex={idx === 0 ? '0' : '-1'}
						class={TAB_BTN_CLASS}>
						{label}
					</button>
				))}
			</div>
			<div id={`code-tabs-panels-${props.labels.length}`} data-code-tabs-panels>
				{props.children}
			</div>
		</div>
	);
};

export const CodeTab: Component<CodeTabProps> = (props) => (
	<div data-code-tab role="tabpanel" class="doc-code-tab">
		{props.children}
	</div>
);

export default CodeTabs;
