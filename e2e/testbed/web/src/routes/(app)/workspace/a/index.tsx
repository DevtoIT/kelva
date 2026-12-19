import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';
import { Link } from '@kelva/router';

import './workspace-a.css';

export const head = { title: 'Workspace A - Kelva Testbed', description: 'Workspace route A with route-scoped CSS.' };

export const WorkspaceAPage: Component = () => {
	const count = signal<number>(0);

	return (
		<article id="workspace-a-page" class="ws-a-accent">
			<h3>Workspace View A</h3>
			<p>This view loads route-scoped CSS via routeStylesheets.</p>
			<div class="tb-row">
				<button
					id="ws-a-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						count.value += 1;
					})}>
					View A Clicks: <span id="ws-a-count">{count}</span>
				</button>
				<Link id="ws-a-to-b" to="/workspace/b" class="tb-link" prefetch="hover">
					Switch to View B
				</Link>
			</div>
		</article>
	);
};

export default WorkspaceAPage;
