import type { Component } from '@kelva/core';

import { Link, Slot } from '@kelva/router';

import '../../styles.css';
import './standalone.css';

export const StandaloneLayout: Component = () => (
	<div id="standalone-layout" class="tb-standalone-shell">
		<header class="tb-header">
			<strong>Standalone Root Layout</strong>
			<Link id="standalone-back" to="/workspace/a" class="tb-link" prefetch="none">
				Return to Workspace A
			</Link>
		</header>
		<main id="standalone-main">
			<Slot />
		</main>
	</div>
);

export default StandaloneLayout;
