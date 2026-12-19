import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { Link, useLocation } from '@kelva/router';

export const SpaNotFoundPage: Component = () => {
	const location = useLocation();

	return (
		<section id="spa-not-found">
			<h1>404 Not Found</h1>
			<p>
				Missing path: <code id="spa-missing-path">{() => location.value.pathname}</code>
			</p>
			<Link id="spa-404-home" to="/">
				Back Home
			</Link>
		</section>
	);
};

export const head: DocumentHead = { title: 'Not Found' };

export default SpaNotFoundPage;
