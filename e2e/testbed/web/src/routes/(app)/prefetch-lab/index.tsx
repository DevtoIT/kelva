import type { Component } from '@kelva/core';

import { Link } from '@kelva/router';

export const head = { title: 'Prefetch Lab - Kelva Testbed', description: 'Link grid exercising prefetch-worker and prefetch-sw Service Worker.' };

export const PrefetchLabPage: Component = () => (
	<section id="prefetch-lab-page" class="tb-card">
		<h1>Prefetch Lab</h1>
		<p>Hover or scroll links below to exercise Kelva prefetch-worker and prefetch-sw caching without duplicate origin fetches.</p>
		<div id="prefetch-grid" class="tb-grid">
			<Link id="prefetch-hover-pure-static" to="/pure-static" class="tb-card tb-link" prefetch="hover">
				Hover: Pure Static
			</Link>
			<Link id="prefetch-hover-landing" to="/landing" class="tb-card tb-link" prefetch="hover">
				Hover: Landing
			</Link>
			<Link id="prefetch-hover-reactive" to="/reactive" class="tb-card tb-link" prefetch="hover">
				Hover: Reactive
			</Link>
			<Link id="prefetch-hover-workspace-a" to="/workspace/a" class="tb-card tb-link" prefetch="hover">
				Hover: Workspace A
			</Link>
			<Link id="prefetch-hover-workspace-b" to="/workspace/b" class="tb-card tb-link" prefetch="hover">
				Hover: Workspace B
			</Link>
			<Link id="prefetch-visible-actions" to="/actions" class="tb-card tb-link" prefetch="visible">
				Visible: Actions
			</Link>
			<Link id="prefetch-none-stream" to="/stream" class="tb-card tb-link" prefetch="none">
				None: Stream
			</Link>
		</div>
	</section>
);

export default PrefetchLabPage;
