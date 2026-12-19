import type { Component, KelvaNode } from '@kelva/core';

export interface CalloutProps {
	variant?: 'note' | 'tip' | 'warning';
	title?: string;
	children?: KelvaNode;
}

export const Callout: Component<CalloutProps> = (props) => (
	<aside
		class={
			props.variant === 'tip'
				? 'doc-callout my-4 border border-ok/35 border-l-4 border-l-ok bg-ok-bg px-4 py-3'
				: props.variant === 'warning'
					? 'doc-callout my-4 border border-accent/35 border-l-4 border-l-accent bg-accent-tint px-4 py-3'
					: 'doc-callout my-4 border border-info/35 border-l-4 border-l-info bg-info-bg px-4 py-3'
		}>
		<div
			class={
				props.variant === 'tip'
					? 'mb-1 font-mono text-xs font-semibold uppercase tracking-[0.08em] text-ok'
					: props.variant === 'warning'
						? 'mb-1 font-mono text-xs font-semibold uppercase tracking-[0.08em] text-accent'
						: 'mb-1 font-mono text-xs font-semibold uppercase tracking-[0.08em] text-info'
			}>
			{props.title !== undefined ? <span>{props.title}</span> : props.variant === 'tip' ? <span>Tip</span> : props.variant === 'warning' ? <span>Warning</span> : <span>Note</span>}
		</div>
		<div class="doc-callout-body text-sm leading-relaxed text-body">{props.children}</div>
	</aside>
);

export default Callout;
