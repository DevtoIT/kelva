import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { Link } from '@kelva/router';

export const SpaAboutPage: Component = () => (
	<section id="spa-about">
		<h1>Layer 1 SPA About</h1>
		<p>Client-side navigation inside the shared SPA layout.</p>
		<Link id="spa-back-home" to="/">
			Back Home
		</Link>
	</section>
);

export const head: DocumentHead = { title: 'About' };

export default SpaAboutPage;
