import type { Component } from '@kelva/core';

import { Link, Slot } from '@kelva/router';

import '../../styles.css';

export const AppLayout: Component = () => (
	<div id="app-layout" class="tb-shell">
		<header class="tb-header">
			<Link id="nav-home" to="/" class="tb-link" activeClass="active" exact>
				Kelva Testbed
			</Link>
			<nav aria-label="Primary" class="tb-nav">
				<Link id="nav-pure-static" to="/pure-static" class="tb-link" activeClass="active" prefetch="hover">
					Pure Static
				</Link>
				<Link id="nav-landing" to="/landing" class="tb-link" activeClass="active" prefetch="hover">
					Landing
				</Link>
				<Link id="nav-stream" to="/stream" class="tb-link" activeClass="active" prefetch="none">
					Stream
				</Link>
				<Link id="nav-reactive" to="/reactive" class="tb-link" activeClass="active" prefetch="hover">
					Reactive
				</Link>
				<Link id="nav-workspace-a" to="/workspace/a" class="tb-link" activeClass="active" prefetch="hover">
					Workspace A
				</Link>
				<Link id="nav-workspace-b" to="/workspace/b" class="tb-link" activeClass="active" prefetch="hover">
					Workspace B
				</Link>
				<Link id="nav-actions" to="/actions" class="tb-link" activeClass="active" prefetch="hover">
					Actions
				</Link>
				<Link id="nav-prefetch-lab" to="/prefetch-lab" class="tb-link" activeClass="active" prefetch="hover">
					Prefetch Lab
				</Link>
				<Link id="nav-standalone" to="/standalone" class="tb-link" activeClass="active" prefetch="none">
					Standalone
				</Link>
			</nav>
		</header>
		<main id="main-content">
			<Slot />
		</main>
	</div>
);

export default AppLayout;
