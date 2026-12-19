import type { Component, i32 } from '@kelva/core';

import { lazy$, signal } from '@kelva/core';
import { Link } from '@kelva/router';

import { BelowFoldIsland } from '~/components/BelowFoldIsland';

export interface LandingProps {
	initialCount: i32;
	headline: string;
}

export const head = { title: 'Landing - Kelva Testbed', description: 'Hero LCP target, inline loader, critical CSS, lazy$ counter, and visible below-the-fold island.' };

export const LandingPage: Component<LandingProps> = (props) => {
	const count = signal<number>(props.initialCount);

	return (
		<div id="landing-page">
			<section class="tb-hero">
				<h1 id="hero-title">{props.headline}</h1>
				<img id="hero-lcp" src="/hero.svg" width="800" height="240" alt="Kelva Testbed Hero" style={{ maxWidth: '100%', height: 'auto', display: 'block' }} />
			</section>

			<section id="landing-counter-card" class="tb-card">
				<h2>Above-the-fold Lazy Counter</h2>
				<p>
					Count: <strong id="count">{count}</strong>
				</p>
				<div class="tb-row">
					<button
						id="counter-inc"
						type="button"
						class="tb-btn"
						onClick$={lazy$(() => {
							count.value += 1;
						})}>
						Increment
					</button>
					<button
						id="counter-dec"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(() => {
							count.value -= 1;
						})}>
						Decrement
					</button>
				</div>
			</section>

			<section class="tb-card">
				<h2>Navigation</h2>
				<div class="tb-row">
					<Link id="link-to-reactive" to="/reactive" class="tb-link" prefetch="hover">
						Go to Reactive
					</Link>
					<Link id="link-to-workspace-a" to="/workspace/a" class="tb-link" prefetch="hover">
						Go to Workspace A
					</Link>
					<Link id="link-to-stream" to="/stream" class="tb-link" prefetch="none">
						Go to Stream
					</Link>
					<Link id="link-to-prefetch" to="/prefetch-lab" class="tb-link" prefetch="hover">
						Go to Prefetch Lab
					</Link>
				</div>
			</section>

			<div id="fold-spacer" class="tb-fold-spacer">
				Scroll 2000px down to trigger the visible island
			</div>

			<BelowFoldIsland />
		</div>
	);
};

export default LandingPage;
