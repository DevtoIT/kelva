import type { Component, KelvaNode } from '@kelva/core';

export interface SectionHeadingProps {
	id?: string;
	number: string;
	children?: KelvaNode;
}

export const SectionHeading: Component<SectionHeadingProps> = (props) => (
	<h2 id={props.id} class="mb-4 flex items-baseline gap-3 border-b-2 border-ink pb-2 text-[clamp(1.4rem,2.6vw,1.875rem)] leading-tight font-semibold tracking-tight text-ink">
		<span class="font-mono text-[0.85em] font-semibold text-accent">{props.number}</span>
		<span>{props.children}</span>
	</h2>
);

export default SectionHeading;
