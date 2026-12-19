import type { Component, i32 } from '@kelva/core';

import { AsyncBoundary, lazy$, signal } from '@kelva/core';

export interface StreamShellProps {
	requestId: string;
}

export interface SlotAProps {
	label: string;
	initialClicks: i32;
}

export interface SlotBProps {
	label: string;
	initialClicks: i32;
}

export interface NestedSlotProps {
	detail: string;
	initialClicks: i32;
}

export const head = { title: 'Stream - Kelva Testbed', description: 'Parallel and nested AsyncBoundary slots controlled by /__ctl latches.' };

export const NestedSlot: Component<NestedSlotProps> = (props) => {
	const clicks = signal<number>(props.initialClicks);

	return (
		<div id="nested-slot-content" class="tb-slot-box">
			<h3>Nested Stream Slot</h3>
			<p id="nested-slot-value">{props.detail}</p>
			<div class="tb-row">
				<button
					id="nested-slot-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						clicks.value += 1;
					})}>
					Click Nested
				</button>
				<span id="nested-slot-clicks">{clicks}</span>
			</div>
		</div>
	);
};

export const SlotA: Component<SlotAProps> = (props) => {
	const clicks = signal<number>(props.initialClicks);

	return (
		<div id="slot-a-content" class="tb-slot-box">
			<h2>Slot A (Resolved)</h2>
			<p id="slot-a-value">{props.label}</p>
			<div class="tb-row">
				<button
					id="slot-a-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						clicks.value += 1;
					})}>
					Click Slot A
				</button>
				<span id="slot-a-clicks">{clicks}</span>
			</div>
		</div>
	);
};

export const SlotB: Component<SlotBProps> = (props) => {
	const clicks = signal<number>(props.initialClicks);

	return (
		<div id="slot-b-content" class="tb-slot-box">
			<h2>Slot B (Resolved)</h2>
			<p id="slot-b-value">{props.label}</p>
			<div class="tb-row">
				<button
					id="slot-b-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						clicks.value += 1;
					})}>
					Click Slot B
				</button>
				<span id="slot-b-clicks">{clicks}</span>
			</div>
			<AsyncBoundary
				fallback={
					<p id="nested-slot-fallback" class="tb-slot-box">
						Loading nested slot...
					</p>
				}>
				{/* @ts-expect-error Server-loaded AsyncBoundary child props are supplied by Routes::nested_slot */}
				<NestedSlot />
			</AsyncBoundary>
		</div>
	);
};

export const StreamPage: Component<StreamShellProps> = (props) => {
	const shellClicks = signal<number>(0);

	return (
		<div id="stream-page">
			<section id="stream-shell" class="tb-card">
				<h1>Streaming Slots</h1>
				<p>
					Request: <code id="stream-request-id">{props.requestId}</code>
				</p>
				<div class="tb-row">
					<button
						id="shell-inc"
						type="button"
						class="tb-btn"
						onClick$={lazy$(() => {
							shellClicks.value += 1;
						})}>
						Increment Shell
					</button>
					<strong id="shell-count">{shellClicks}</strong>
				</div>
			</section>

			<section id="stream-slots" class="tb-card">
				<AsyncBoundary
					fallback={
						<p id="slot-a-fallback" class="tb-slot-box">
							Loading Slot A...
						</p>
					}>
					{/* @ts-expect-error Server-loaded AsyncBoundary child props are supplied by Routes::slot_a */}
					<SlotA />
				</AsyncBoundary>
				<AsyncBoundary
					fallback={
						<p id="slot-b-fallback" class="tb-slot-box">
							Loading Slot B...
						</p>
					}>
					{/* @ts-expect-error Server-loaded AsyncBoundary child props are supplied by Routes::slot_b */}
					<SlotB />
				</AsyncBoundary>
			</section>
		</div>
	);
};

export default StreamPage;
