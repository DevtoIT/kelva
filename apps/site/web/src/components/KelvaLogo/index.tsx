import type { Component } from '@kelva/core';

export interface KelvaLogoProps {
	width?: number;
	height?: number;
}

export const KelvaLogo: Component<KelvaLogoProps> = (props) => (
	<svg width={props.width ?? 24} height={props.height ?? 22} viewBox="0 0 26 24" aria-hidden="true" class="block shrink-0">
		<rect x="2" y="2" width="22" height="5" fill="none" stroke="currentColor" stroke-width="1.6" />
		<rect x="2" y="9.5" width="22" height="5" fill="none" stroke="currentColor" stroke-width="1.6" />
		<rect x="2" y="17" width="22" height="5" class="fill-accent stroke-accent" stroke-width="1.6" />
	</svg>
);

export default KelvaLogo;
