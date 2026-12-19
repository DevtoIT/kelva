import type { Component, i32 } from '@kelva/core';

import { computed, lazy$, onMountClient, ScopeRegistry, signal, store } from '@kelva/core';

export interface ReactiveProps {
	initialCount: i32;
	initialTitle: string;
}

interface ScopeClientWidget {
	readonly label: string;
	pings: number;
}

export const head = {
	title: 'Reactive - Kelva Testbed',
	description: 'Signals, computed values, stores, TextRunTable runs, dynamic attributes, conditionals, lists, and ScopeRegistry.',
};

export const ReactivePage: Component<ReactiveProps> = (props) => {
	const count = signal<number>(props.initialCount);
	const doubled = computed(() => count.value * 2);
	const active = signal<boolean>(false);
	const showDetails = signal<boolean>(true);
	const items = signal<string[]>(['alpha', 'beta', 'gamma']);
	const scopePings = signal<number>(0);
	const scopeLabel = signal<string>('unmounted');

	const state = store({ title: props.initialTitle, clicks: 0, accent: '#047857' });

	onMountClient(() => {
		const widget: ScopeClientWidget = { label: 'client-heap-widget', pings: 0 };
		ScopeRegistry.set(9001, widget);
		scopeLabel.value = widget.label;
		return () => {
			ScopeRegistry.delete(9001);
		};
	});

	return (
		<div id="reactive-page">
			<section class="tb-card">
				<h1>Reactivity Lab</h1>
				<p id="text-runs">
					Count: {count} | Doubled: {doubled} | Title: {state.title} | StoreClicks: {state.clicks}
				</p>
				<div class="tb-row">
					<button
						id="reactive-inc"
						type="button"
						class="tb-btn"
						onClick$={lazy$(() => {
							count.value += 1;
							state.clicks += 1;
						})}>
						Increment
					</button>
					<button
						id="reactive-title-toggle"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(() => {
							state.title = state.title === 'Kelva' ? 'Resumable' : 'Kelva';
							state.accent = state.accent === '#047857' ? '#1d4ed8' : '#047857';
						})}>
						Toggle Store Title
					</button>
				</div>
			</section>

			<section class="tb-card">
				<h2>Dynamic Attributes and Styles</h2>
				<div
					id="attr-target"
					data-active={active.value ? 'true' : 'false'}
					style={{ borderWidth: '2px', borderStyle: 'solid', borderColor: state.accent, padding: '0.75rem', borderRadius: '0.375rem' }}>
					Active state: <strong id="attr-state">{active.value ? 'on' : 'off'}</strong>
				</div>
				<button
					id="toggle-attr"
					type="button"
					class="tb-btn"
					style={{ marginTop: '0.75rem' }}
					onClick$={lazy$(() => {
						active.value = !active.value;
					})}>
					Toggle Active
				</button>
			</section>

			<section class="tb-card">
				<h2>Structural Conditional</h2>
				<button
					id="toggle-conditional"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						showDetails.value = !showDetails.value;
					})}>
					Toggle Details
				</button>
				{showDetails.value ? (
					<div id="conditional-on" class="tb-slot-box" style={{ marginTop: '0.75rem' }}>
						Conditional branch: visible
					</div>
				) : (
					<div id="conditional-off" class="tb-slot-box" style={{ marginTop: '0.75rem' }}>
						Conditional branch: hidden
					</div>
				)}
			</section>

			<section class="tb-card">
				<h2>Structural List</h2>
				<div class="tb-row" style={{ marginBottom: '0.75rem' }}>
					<button
						id="list-add"
						type="button"
						class="tb-btn"
						onClick$={lazy$(() => {
							items.value = [...items.value, `item-${items.value.length + 1}`];
						})}>
						Add Item
					</button>
					<button
						id="list-remove"
						type="button"
						class="tb-btn tb-btn-secondary"
						onClick$={lazy$(() => {
							items.value = items.value.slice(0, -1);
						})}>
						Remove Last
					</button>
				</div>
				<ul id="reactive-list">
					{items.value.map((item) => (
						<li key={item} data-item={item}>
							{item}
						</li>
					))}
				</ul>
			</section>

			<section class="tb-card">
				<h2>ScopeRegistry Client Object</h2>
				<p>
					Label: <strong id="scope-label">{scopeLabel}</strong> | Pings: <strong id="scope-pings">{scopePings}</strong>
				</p>
				<button
					id="scope-ping"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						const widget = ScopeRegistry.get(9001) as ScopeClientWidget | undefined;
						if (widget !== undefined) {
							widget.pings += 1;
							scopePings.value = widget.pings;
							scopeLabel.value = widget.label;
						}
					})}>
					Ping Client Object
				</button>
			</section>
		</div>
	);
};

export default ReactivePage;
