import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { computed, signal } from '@kelva/core';

export const SpaHomePage: Component = () => {
	const count = signal(0);
	const doubled = computed(() => count.value * 2);

	return (
		<section id="spa-home">
			<h1>Layer 1 SPA Home</h1>
			<p>
				Count: <strong id="spa-count">{count}</strong> | Doubled: <strong id="spa-doubled">{doubled}</strong>
			</p>
			<button
				id="spa-inc"
				type="button"
				class="spa-btn"
				onClick$={() => {
					count.value += 1;
				}}>
				Increment SPA
			</button>
		</section>
	);
};

export const head: DocumentHead = { title: 'Home' };

export default SpaHomePage;
