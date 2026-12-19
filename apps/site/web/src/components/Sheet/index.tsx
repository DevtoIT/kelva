import type { Component, KelvaNode } from '@kelva/core';

export interface SheetProps {
	id?: string;
	ariaLabel?: string;
	headerLeft: string;
	headerRight: string;
	footerLeft?: string;
	footerRight?: string;
	flush?: boolean;
	contentAuto?: boolean;
	children?: KelvaNode;
}

export const Sheet: Component<SheetProps> = (props) => (
	<section
		id={props.id}
		aria-label={props.ariaLabel}
		class={
			props.contentAuto
				? 'content-auto mx-auto mb-3.5 max-w-[1360px] border-y border-frame bg-paper shadow-[0_20px_36px_-30px_var(--shadow)] md:mb-7 md:border'
				: 'mx-auto mb-3.5 max-w-[1360px] border-y border-frame bg-paper shadow-[0_20px_36px_-30px_var(--shadow)] md:mb-7 md:border'
		}>
		<div class="flex flex-wrap items-baseline justify-between gap-x-4.5 gap-y-1.5 border-b border-ink px-[var(--sheet-px)] pt-3 pb-2 text-xs font-semibold uppercase tracking-[0.09em] text-ink">
			<span>{props.headerLeft}</span>
			<span class="font-medium text-dim">{props.headerRight}</span>
		</div>
		<div class={props.flush ? '' : 'px-[var(--sheet-px)] pt-5.5 pb-7 md:pt-6.5 md:pb-9'}>{props.children}</div>
		{props.footerLeft !== undefined || props.footerRight !== undefined ? (
			<div class="flex flex-wrap items-baseline justify-between gap-x-4.5 gap-y-1.5 border-t border-ink px-[var(--sheet-px)] pt-2 pb-3 text-xs font-medium uppercase tracking-[0.07em] text-dim">
				<span>{props.footerLeft ?? ''}</span>
				<span class="font-semibold text-ink">{props.footerRight ?? ''}</span>
			</div>
		) : null}
	</section>
);

export default Sheet;
