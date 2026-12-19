import type { Component } from '@kelva/core';

export const head = { title: 'Standalone - Kelva Testbed', description: 'Separate root layout route for cross-layout navigation fallback testing.' };

export const StandalonePage: Component = () => (
	<section id="standalone-page" class="standalone-banner">
		<h1>Standalone Layout Route</h1>
		<p>Navigating here from /workspace/a crosses root layouts and falls back to full navigation.</p>
	</section>
);

export default StandalonePage;
