import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { Link, Slot } from '@kelva/router';

export const SpaLayout: Component = () => (
	<div id="spa-layout">
		<header>
			<nav class="spa-nav" aria-label="SPA">
				<Link id="spa-nav-home" to="/" exact>
					Home
				</Link>
				<Link id="spa-nav-about" to="/about">
					About
				</Link>
				<Link id="spa-nav-missing" to="/does-not-exist">
					Missing
				</Link>
			</nav>
			<div style={{ marginBottom: '1rem' }}>
				<label for="spa-layout-note">SPA Note: </label>
				<input id="spa-layout-note" type="text" placeholder="Persists across SPA nav" />
			</div>
		</header>
		<main>
			<Slot />
		</main>
	</div>
);

export const head: DocumentHead = ({ head: childHead }) => ({ title: childHead.title ? `${childHead.title} - Layer 1 SPA` : 'Layer 1 SPA' });

export default SpaLayout;
