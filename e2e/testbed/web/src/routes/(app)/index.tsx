import type { Component } from '@kelva/core';

import { Link } from '@kelva/router';

export const head = { title: 'Kelva E2E Testbed', description: 'Full-feature Layer 2 Kelva testbed application.' };

export const IndexPage: Component = () => (
	<section id="index-page" class="tb-card">
		<h1>Kelva E2E Testbed</h1>
		<p>Reference routes covering static SSR, resumable islands, streaming slots, reactivity, nested layouts, RPC actions, and prefetching.</p>
		<ul>
			<li>
				<Link to="/pure-static">Pure Static MDX</Link>
			</li>
			<li>
				<Link to="/landing">Landing</Link>
			</li>
			<li>
				<Link to="/stream">Streaming</Link>
			</li>
			<li>
				<Link to="/reactive">Reactive</Link>
			</li>
			<li>
				<Link to="/workspace/a">Workspace A</Link>
			</li>
			<li>
				<Link to="/workspace/b">Workspace B</Link>
			</li>
			<li>
				<Link to="/standalone">Standalone</Link>
			</li>
			<li>
				<Link to="/actions">Actions</Link>
			</li>
			<li>
				<Link to="/prefetch-lab">Prefetch Lab</Link>
			</li>
		</ul>
	</section>
);

export default IndexPage;
