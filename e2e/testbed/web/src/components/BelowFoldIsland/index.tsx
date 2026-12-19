import type { Component } from '@kelva/core';

import { lazy$, onMountClient, signal } from '@kelva/core';

export const BelowFoldIsland: Component = () => {
	const status = signal<string>('waiting');
	const pings = signal<number>(0);

	onMountClient(
		() => {
			status.value = 'mounted';
		},
		{ trigger: 'visible' },
	);

	return (
		<section id="below-fold-island" class="tb-card" data-status={status.value}>
			<h2>Below-the-fold Visible Island</h2>
			<p>
				Island status: <strong id="below-fold-status">{status}</strong>
			</p>
			<p>
				Island pings: <strong id="below-fold-pings">{pings}</strong>
			</p>
			<button
				id="below-fold-ping"
				type="button"
				class="tb-btn"
				onClick$={lazy$(() => {
					pings.value += 1;
				})}>
				Ping Island
			</button>
		</section>
	);
};

export default BelowFoldIsland;
