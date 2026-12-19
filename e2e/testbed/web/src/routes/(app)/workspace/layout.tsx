import type { Component } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';
import { Link, Slot } from '@kelva/router';

export const WorkspaceLayout: Component = () => {
	const layoutCount = signal<number>(0);

	return (
		<div id="workspace-layout" class="tb-card">
			<header class="tb-header">
				<h2>Workspace Shared Layout</h2>
				<nav aria-label="Workspace" class="tb-nav">
					<Link id="ws-link-a" to="/workspace/a" class="tb-link" activeClass="active" prefetch="hover">
						Tab A
					</Link>
					<Link id="ws-link-b" to="/workspace/b" class="tb-link" activeClass="active" prefetch="hover">
						Tab B
					</Link>
					<Link id="ws-link-standalone" to="/standalone" class="tb-link" prefetch="none">
						Exit to Standalone
					</Link>
				</nav>
			</header>

			<div id="workspace-persistent-state" class="tb-row" style={{ marginBottom: '1rem' }}>
				<label for="layout-note">Layout note:</label>
				<input id="layout-note" type="text" class="tb-input" placeholder="Persists across soft nav" />
				<button
					id="layout-inc"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						layoutCount.value += 1;
					})}>
					Layout Count: <span id="layout-count">{layoutCount}</span>
				</button>
			</div>

			<section id="workspace-slot">
				<Slot />
			</section>
		</div>
	);
};

export default WorkspaceLayout;
