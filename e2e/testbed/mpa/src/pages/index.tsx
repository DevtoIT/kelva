import type { Component } from '@kelva/core';

import { computed, signal } from '@kelva/core';

export const head = { title: 'Layer 0 MPA Home', description: 'Layer 0 MPA counter page.' };

export const MpaHomePage: Component = () => {
	const count = signal(0);
	const doubled = computed(() => count.value * 2);

	return (
		<main id="mpa-page">
			<h1>Layer 0 MPA</h1>
			<p>
				Count: <strong id="mpa-count">{count}</strong> | Doubled: <strong id="mpa-doubled">{doubled}</strong>
			</p>
			<button
				id="mpa-inc"
				type="button"
				class="mpa-btn"
				onClick$={() => {
					count.value += 1;
				}}>
				Increment MPA
			</button>
			<nav style={{ marginTop: '1rem' }}>
				<a id="mpa-to-about" href="/about/">
					About MDX Page
				</a>
			</nav>
		</main>
	);
};

export default MpaHomePage;
