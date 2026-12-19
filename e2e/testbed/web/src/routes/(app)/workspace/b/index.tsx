import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';
import { Link } from '@kelva/router';

import './workspace-b.css';

export const head = { title: 'Workspace B - Kelva Testbed', description: 'Workspace route B with route-scoped CSS.' };

export const WorkspaceBPage: Component = () => {
	const count = signal<number>(0);

	return (
		<article id="workspace-b-page" class="ws-b-accent">
			<h3>Workspace View B</h3>
			<p>This view loads its own route-scoped CSS while keeping parent layout state.</p>
			<div class="tb-row">
				<button
					id="ws-b-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						count.value += 1;
					})}>
					View B Clicks: <span id="ws-b-count">{count}</span>
				</button>
				<Link id="ws-b-to-a" to="/workspace/a" class="tb-link" prefetch="hover">
					Switch to View A
				</Link>
			</div>
		</article>
	);
};

export default WorkspaceBPage;
