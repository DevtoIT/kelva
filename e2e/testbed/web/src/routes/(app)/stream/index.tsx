import type { AsyncComponent, Component, i32 } from '@kelva/core';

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

export interface ParamSlotLoadedProps {
	resolvedSummary: string;
	initialClicks: i32;
}

export interface ParamSlotInputProps {
	topic: string;
	multiplier: number;
}

export const head = { title: 'Stream - Kelva Testbed', description: 'Parallel, nested, and parameterized AsyncBoundary slots controlled by /__ctl latches.' };

export const NestedSlot: AsyncComponent<NestedSlotProps> = (props) => {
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

export const SlotA: AsyncComponent<SlotAProps> = (props) => {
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

export const SlotB: AsyncComponent<SlotBProps> = (props) => {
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
				<NestedSlot />
			</AsyncBoundary>
		</div>
	);
};

export const ParamSlot: AsyncComponent<ParamSlotLoadedProps, ParamSlotInputProps> = (props) => {
	const clicks = signal<number>(props.initialClicks);
	const step = signal<number>(props.multiplier);

	return (
		<div id="param-slot-content" class="tb-slot-box">
			<h2>Parameterized Slot</h2>
			<p id="param-slot-topic">{props.topic}</p>
			<p id="param-slot-summary">{props.resolvedSummary}</p>
			<div class="tb-row">
				<button
					id="param-slot-btn"
					type="button"
					class="tb-btn"
					onClick$={lazy$(() => {
						clicks.value += step.value;
					})}>
					Add {props.multiplier}
				</button>
				<span id="param-slot-clicks">{clicks}</span>
			</div>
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
					<SlotA />
				</AsyncBoundary>
				<AsyncBoundary
					fallback={
						<p id="slot-b-fallback" class="tb-slot-box">
							Loading Slot B...
						</p>
					}>
					<SlotB />
				</AsyncBoundary>
				<AsyncBoundary
					fallback={
						<p id="param-slot-fallback" class="tb-slot-box">
							Loading Parameterized Slot...
						</p>
					}>
					<ParamSlot topic={`topic:${props.requestId}`} multiplier={3} />
				</AsyncBoundary>
			</section>
		</div>
	);
};

export default StreamPage;
