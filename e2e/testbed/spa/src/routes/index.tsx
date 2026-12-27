import type { Component } from '@kelva/core';
import type { DocumentHead } from '@kelva/router';

import { computed, ErrorBoundary, lazy$, Portal, signal } from '@kelva/core';
import { Link } from '@kelva/router';

import { useSpaTheme } from '../theme-context';

const CrashingWidget: Component<{ crash: boolean }> = (props) => {
	if (props.crash) {
		throw new Error('spa-boundary-boom');
	}
	return <p id="spa-boundary-ok">Boundary Child Healthy</p>;
};

export const SpaHomePage: Component = () => {
	const count = signal(0);
	const doubled = computed(() => count.value * 2);
	const { theme } = useSpaTheme();

	const portalOpen = signal(false);
	const shouldCrash = signal(false);
	const linkTo = signal<string>('/about');
	const linkSearch = signal<string>('?tab=alpha');
	const lazyResult = signal<string>('idle');

	return (
		<section id="spa-home">
			<h1>Layer 1 SPA Home</h1>
			<p>
				Count: <strong id="spa-count">{count}</strong> | Doubled: <strong id="spa-doubled">{doubled}</strong> | Theme: <strong id="spa-theme-value">{theme}</strong>
			</p>
			<button
				id="spa-inc"
				type="button"
				class="spa-btn"
				onClick$={() => {
					count.value += 1;
				}}>
				Increment SPA
			</button>

			<div id="spa-reactive-link-section" style={{ marginTop: '1rem' }}>
				<Link id="spa-reactive-link" to={linkTo} search={linkSearch}>
					Dynamic Route Link
				</Link>
				<button
					id="spa-update-link"
					type="button"
					class="spa-btn"
					onClick$={() => {
						linkSearch.value = '?tab=beta';
					}}>
					Update Link Search
				</button>
			</div>

			<div id="spa-portal-section" style={{ marginTop: '1rem' }}>
				<button
					id="spa-portal-toggle"
					type="button"
					class="spa-btn"
					onClick$={() => {
						portalOpen.value = !portalOpen.value;
					}}>
					Toggle Portal
				</button>
				{() =>
					portalOpen.value ? (
						<Portal target="#spa-portal-root">
							<div id="spa-portal-modal">
								Portal Active (<span id="spa-portal-theme">{theme}</span>)
							</div>
						</Portal>
					) : null
				}
			</div>

			<div id="spa-error-section" style={{ marginTop: '1rem' }}>
				<button
					id="spa-trigger-crash"
					type="button"
					class="spa-btn"
					onClick$={() => {
						shouldCrash.value = true;
					}}>
					Trigger ErrorBoundary
				</button>
				<ErrorBoundary
					fallback={(err, reset) => (
						<div id="spa-error-fallback">
							<span id="spa-error-message">{err instanceof Error ? err.message : String(err)}</span>
							<button
								id="spa-error-reset"
								type="button"
								class="spa-btn"
								onClick$={() => {
									shouldCrash.value = false;
									reset();
								}}>
								Reset Boundary
							</button>
						</div>
					)}>
					{() => <CrashingWidget crash={shouldCrash.value} />}
				</ErrorBoundary>
			</div>

			<div id="spa-lazy-section" style={{ marginTop: '1rem' }}>
				<button
					id="spa-lazy-btn"
					type="button"
					class="spa-btn"
					onClick$={lazy$(() => {
						// Exceed the 1024-byte threshold so @kelva/vite splits this lazy$() handler into its own dynamic import() chunk.
						const matrix: ReadonlyArray<readonly [string, number]> = [
							['alpha-segment-01', 101],
							['bravo-segment-02', 102],
							['charlie-segment-03', 103],
							['delta-segment-04', 104],
							['echo-segment-05', 105],
							['foxtrot-segment-06', 106],
							['golf-segment-07', 107],
							['hotel-segment-08', 108],
							['india-segment-09', 109],
							['juliet-segment-10', 110],
							['kilo-segment-11', 111],
							['lima-segment-12', 112],
							['mike-segment-13', 113],
							['november-segment-14', 114],
							['oscar-segment-15', 115],
							['papa-segment-16', 116],
							['quebec-segment-17', 117],
							['romeo-segment-18', 118],
							['sierra-segment-19', 119],
							['tango-segment-20', 120],
							['uniform-segment-21', 121],
							['victor-segment-22', 122],
							['whiskey-segment-23', 123],
							['xray-segment-24', 124],
							['yankee-segment-25', 125],
							['zulu-segment-26', 126],
						];
						let total = 0;
						let firstKey = '';
						let lastKey = '';
						for (let idx = 0; idx < matrix.length; idx += 1) {
							const entry = matrix[idx];
							if (entry !== undefined) {
								if (idx === 0) {
									firstKey = entry[0];
								}
								lastKey = entry[0];
								total += entry[1];
							}
						}
						lazyResult.value = `lazy-split:${firstKey}:${lastKey}:${total}:count=${count.value}`;
					})}>
					Run Split Lazy Handler
				</button>
				<strong id="spa-lazy-result">{lazyResult}</strong>
			</div>
		</section>
	);
};

export const head: DocumentHead = { title: 'Home' };

export default SpaHomePage;
