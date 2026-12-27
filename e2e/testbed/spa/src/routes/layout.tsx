import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { signal } from '@kelva/core';
import { Link, Slot } from '@kelva/router';

import { SpaThemeContext } from '../theme-context';

export const SpaLayout: Component = () => {
	const theme = signal<'light' | 'dark'>('light');
	const toggle = (): void => {
		theme.value = theme.value === 'light' ? 'dark' : 'light';
	};

	return (
		<SpaThemeContext.Provider value={{ theme, toggle }}>
			<div id="spa-layout" data-theme={theme}>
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
						<button id="spa-theme-toggle" type="button" class="spa-btn" onClick$={toggle}>
							Toggle Theme
						</button>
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
		</SpaThemeContext.Provider>
	);
};

export const head: DocumentHead = ({ head: childHead }) => ({ title: childHead.title ? `${childHead.title} - Layer 1 SPA` : 'Layer 1 SPA' });

export default SpaLayout;
