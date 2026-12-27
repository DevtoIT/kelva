declare const signalBrand: unique symbol;
declare const writableSignalBrand: unique symbol;

const SIGNAL_KEY = Symbol.for('kelva.signal');

const CLEAN = 0;
const CHECK = 1;
const DIRTY = 2;
type NodeState = typeof CLEAN | typeof CHECK | typeof DIRTY;

const MAX_FLUSH_ITERATIONS = 10_000;

interface ReactiveSubscriber {
	mark(state: NodeState): void;
}

interface ReactiveSource {
	version: number;
	depth: number;
	refresh(): void;
	addSubscriber(sub: ReactiveSubscriber): void;
	removeSubscriber(sub: ReactiveSubscriber): void;
}

interface ReactiveConsumer {
	track(source: ReactiveSource): void;
}

interface Flushable {
	depth: number;
	queued: boolean;
	flush(): void;
}

interface DepLink {
	source: ReactiveSource;
	version: number;
	next: DepLink | null;
}

export interface ReadonlySignal<T> {
	readonly [signalBrand]: true;
	readonly value: T;
	peek(): T;
	subscribe(listener: (value: T) => void): () => void;
}

export interface Signal<T> extends ReadonlySignal<T> {
	readonly [writableSignalBrand]: (value: T) => void;
	value: T;
}

export type ElementRef<E extends Element = Element> = Signal<E | null>;

export interface ElementRefTarget<in E extends Element = Element> {
	readonly [signalBrand]: true;
	readonly [writableSignalBrand]: (value: E | null) => void;
}

let activeConsumer: ReactiveConsumer | null = null;
let activeCleanupRegistrar: ((cleanup: () => void) => void) | null = null;
let batchDepth = 0;
let flushing = false;
const pendingEffects: Flushable[] = [];

export function runWithCleanupRegistrar<T>(registrar: ((cleanup: () => void) => void) | null, fn: () => T): T {
	const prev = activeCleanupRegistrar;
	activeCleanupRegistrar = registrar;
	try {
		return fn();
	} finally {
		activeCleanupRegistrar = prev;
	}
}

export function onCleanup(fn: () => void): void {
	activeCleanupRegistrar?.(fn);
}

function enqueueEffect(effect: Flushable): void {
	if (!effect.queued) {
		effect.queued = true;
		pendingEffects.push(effect);
	}
}

function dequeueMinDepthEffect(): Flushable | undefined {
	const len = pendingEffects.length;
	if (len === 0) {
		return undefined;
	}
	if (len === 1) {
		const item = pendingEffects.pop();
		if (item !== undefined) {
			item.queued = false;
		}
		return item;
	}
	let bestIdx = 0;
	let bestDepth = (pendingEffects[0] as Flushable).depth;
	for (let i = 1; i < len; i += 1) {
		const d = (pendingEffects[i] as Flushable).depth;
		if (d < bestDepth) {
			bestDepth = d;
			bestIdx = i;
		}
	}
	const item = pendingEffects[bestIdx] as Flushable;
	const last = pendingEffects.pop() as Flushable;
	if (bestIdx < len - 1) {
		pendingEffects[bestIdx] = last;
	}
	item.queued = false;
	return item;
}

function removePendingEffect(effect: Flushable): void {
	if (!effect.queued) {
		return;
	}
	effect.queued = false;
	const idx = pendingEffects.indexOf(effect);
	if (idx >= 0) {
		const last = pendingEffects.pop() as Flushable;
		if (idx < pendingEffects.length) {
			pendingEffects[idx] = last;
		}
	}
}

function hasChangedDepLink(head: DepLink | null): boolean {
	let link = head;
	while (link !== null) {
		link.source.refresh();
		if (link.source.version !== link.version) {
			return true;
		}
		link = link.next;
	}
	return false;
}

function computeDepthFromLinks(head: DepLink | null): number {
	let maxDepth = -1;
	let link = head;
	while (link !== null) {
		if (link.source.depth > maxDepth) {
			maxDepth = link.source.depth;
		}
		link = link.next;
	}
	return maxDepth + 1;
}

export function hasActiveConsumer(): boolean {
	return activeConsumer !== null;
}

export function batch<T>(fn: () => T): T {
	batchDepth += 1;
	let result: T;
	let failed = false;
	try {
		result = fn();
	} catch (err) {
		failed = true;
		throw err;
	} finally {
		batchDepth -= 1;
		if (batchDepth === 0) {
			if (failed) {
				try {
					flushEffects();
				} catch {}
			} else {
				flushEffects();
			}
		}
	}
	return result;
}

export function untracked<T>(fn: () => T): T {
	const prev = activeConsumer;
	activeConsumer = null;
	try {
		return fn();
	} finally {
		activeConsumer = prev;
	}
}

function flushEffects(): void {
	if (flushing || batchDepth > 0) {
		return;
	}
	flushing = true;
	let iterations = 0;
	let hasError = false;
	let firstError: unknown;
	try {
		while (pendingEffects.length > 0) {
			iterations += 1;
			if (iterations > MAX_FLUSH_ITERATIONS) {
				for (const eff of pendingEffects) {
					eff.queued = false;
				}
				pendingEffects.length = 0;
				throw new Error('Reactive flush cycle exceeded maximum iterations');
			}
			const next = dequeueMinDepthEffect();
			if (next === undefined) {
				break;
			}
			try {
				next.flush();
			} catch (err) {
				if (!hasError) {
					hasError = true;
					firstError = err;
				}
			}
		}
	} finally {
		flushing = false;
	}
	if (hasError) {
		throw firstError;
	}
}

class SignalSubscription<T> implements ReactiveSubscriber, Flushable {
	readonly #source: ReactiveSource & { peek(): T };
	readonly #listener: (value: T) => void;
	#lastVersion: number;
	#disposed: boolean = false;
	depth: number;
	queued: boolean = false;

	constructor(source: ReactiveSource & { peek(): T }, listener: (value: T) => void) {
		this.#source = source;
		this.#listener = listener;
		source.refresh();
		this.#lastVersion = source.version;
		this.depth = source.depth + 1;
		source.addSubscriber(this);
	}

	mark(_state: NodeState): void {
		if (!this.#disposed) {
			this.depth = this.#source.depth + 1;
			enqueueEffect(this);
		}
	}

	flush(): void {
		if (this.#disposed) {
			return;
		}
		this.#source.refresh();
		if (this.#source.version === this.#lastVersion) {
			return;
		}
		this.#lastVersion = this.#source.version;
		const nextValue = this.#source.peek();
		untracked(() => {
			this.#listener(nextValue);
		});
	}

	dispose(): void {
		if (this.#disposed) {
			return;
		}
		this.#disposed = true;
		removePendingEffect(this);
		this.#source.removeSubscriber(this);
	}
}

function notifySubscribersDirty(subs: Set<ReactiveSubscriber> | null): void {
	if (subs === null || subs.size === 0) {
		return;
	}
	batchDepth += 1;
	try {
		for (const sub of subs) {
			sub.mark(DIRTY);
		}
	} finally {
		batchDepth -= 1;
	}
	flushEffects();
}

function detachAllDepLinks(owner: DepListOwner): void {
	let link = owner.depHead;
	while (link !== null) {
		link.source.removeSubscriber(owner);
		link = link.next;
	}
}

class SignalImpl<T> implements Signal<T>, ReactiveSource {
	declare readonly [signalBrand]: true;
	declare readonly [writableSignalBrand]: (value: T) => void;
	readonly [SIGNAL_KEY] = true;
	version = 0;
	depth = 0;
	#value: T;
	#subscribers: Set<ReactiveSubscriber> | null = null;

	constructor(initialValue: T) {
		this.#value = initialValue;
	}

	get value(): T {
		activeConsumer?.track(this);
		return this.#value;
	}

	set value(next: T) {
		if (Object.is(this.#value, next)) {
			return;
		}
		this.#value = next;
		this.version += 1;
		notifySubscribersDirty(this.#subscribers);
	}

	peek(): T {
		return this.#value;
	}

	refresh(): void {}

	addSubscriber(sub: ReactiveSubscriber): void {
		this.#subscribers ??= new Set();
		this.#subscribers.add(sub);
	}

	removeSubscriber(sub: ReactiveSubscriber): void {
		this.#subscribers?.delete(sub);
	}

	subscribe(listener: (value: T) => void): () => void {
		const sub = new SignalSubscription(this, listener);
		return () => sub.dispose();
	}
}

interface DepListOwner extends ReactiveSubscriber {
	depHead: DepLink | null;
	depTail: DepLink | null;
	depCursor: DepLink | null;
}

function trackDepLink(owner: DepListOwner, source: ReactiveSource, active: boolean): void {
	const cursor = owner.depCursor;
	if (cursor !== null && cursor.source === source) {
		cursor.version = source.version;
		owner.depTail = cursor;
		owner.depCursor = cursor.next;
		return;
	}

	const tail = owner.depTail;
	// Check if already tracked in the active prefix [head..tail].
	if (tail !== null) {
		let scan = owner.depHead;
		while (scan !== null) {
			if (scan.source === source) {
				scan.version = source.version;
				return;
			}
			if (scan === tail) {
				break;
			}
			scan = scan.next;
		}
	}

	// Check if source exists later in the unused suffix [cursor.next..end] (reordered dep).
	if (cursor !== null) {
		let prev = cursor;
		let cur = cursor.next;
		while (cur !== null) {
			if (cur.source === source) {
				prev.next = cur.next;
				cur.version = source.version;
				cur.next = cursor;
				if (tail !== null) {
					tail.next = cur;
				} else {
					owner.depHead = cur;
				}
				owner.depTail = cur;
				return;
			}
			prev = cur;
			cur = cur.next;
		}
	}

	// Brand-new dependency.
	const link: DepLink = { source, version: source.version, next: cursor };
	if (active) {
		source.addSubscriber(owner);
	}
	if (tail !== null) {
		tail.next = link;
	} else {
		owner.depHead = link;
	}
	owner.depTail = link;
}

function trimUnusedLinks(owner: DepListOwner, active: boolean): void {
	let dropped = owner.depCursor;
	if (owner.depTail !== null) {
		owner.depTail.next = null;
	} else {
		owner.depHead = null;
	}
	owner.depTail = null;
	owner.depCursor = null;
	if (active) {
		while (dropped !== null) {
			dropped.source.removeSubscriber(owner);
			dropped = dropped.next;
		}
	}
}

class ComputedImpl<T> implements ReadonlySignal<T>, ReactiveSource, DepListOwner, ReactiveConsumer {
	declare readonly [signalBrand]: true;
	readonly [SIGNAL_KEY] = true;
	version = 0;
	depth = 1;
	readonly #fn: () => T;
	#subscribers: Set<ReactiveSubscriber> | null = null;
	depHead: DepLink | null = null;
	depTail: DepLink | null = null;
	depCursor: DepLink | null = null;
	#value!: T;
	#hasValue: boolean = false;
	#state: NodeState = DIRTY;
	#computing: boolean = false;

	constructor(fn: () => T) {
		this.#fn = fn;
	}

	#hasSubscribers(): boolean {
		return this.#subscribers !== null && this.#subscribers.size > 0;
	}

	get value(): T {
		this.refresh();
		activeConsumer?.track(this);
		return this.#value;
	}

	peek(): T {
		this.refresh();
		return this.#value;
	}

	track(source: ReactiveSource): void {
		trackDepLink(this, source, this.#hasSubscribers());
	}

	mark(state: NodeState): void {
		if (state > this.#state) {
			this.#state = state;
			const subs = this.#subscribers;
			if (subs !== null) {
				for (const sub of subs) {
					sub.mark(CHECK);
				}
			}
		}
	}

	refresh(): void {
		if (!this.#hasValue) {
			this.#recompute();
			return;
		}

		if (!this.#hasSubscribers()) {
			if (hasChangedDepLink(this.depHead)) {
				this.#recompute();
			} else {
				this.#state = CLEAN;
			}
			return;
		}

		if (this.#state === CLEAN) {
			return;
		}

		if (this.#state === CHECK && !hasChangedDepLink(this.depHead)) {
			this.#state = CLEAN;
			return;
		}

		this.#recompute();
	}

	addSubscriber(sub: ReactiveSubscriber): void {
		const wasEmpty = !this.#hasSubscribers();
		if (wasEmpty) {
			this.refresh();
			let link = this.depHead;
			while (link !== null) {
				link.source.addSubscriber(this);
				link = link.next;
			}
		}
		this.#subscribers ??= new Set();
		this.#subscribers.add(sub);
	}

	removeSubscriber(sub: ReactiveSubscriber): void {
		if (this.#subscribers === null || !this.#subscribers.delete(sub)) {
			return;
		}
		if (this.#subscribers.size === 0) {
			detachAllDepLinks(this);
		}
	}

	subscribe(listener: (value: T) => void): () => void {
		const sub = new SignalSubscription(this, listener);
		return () => sub.dispose();
	}

	#recompute(): void {
		if (this.#computing) {
			throw new Error('Cycle detected in computed signal');
		}
		this.#computing = true;
		const prevConsumer = activeConsumer;
		this.depTail = null;
		this.depCursor = this.depHead;
		activeConsumer = this;
		ensureKbpSignalTracker();
		try {
			const nextValue = this.#fn();
			if (!this.#hasValue || !Object.is(this.#value, nextValue)) {
				this.#value = nextValue;
				this.#hasValue = true;
				this.version += 1;
			}
			this.#state = CLEAN;
		} finally {
			activeConsumer = prevConsumer;
			this.#computing = false;
			trimUnusedLinks(this, this.#hasSubscribers());
			this.depth = computeDepthFromLinks(this.depHead);
		}
	}
}

type EffectFn = (() => (() => void) | undefined) | (() => void);

class EffectNode implements DepListOwner, ReactiveConsumer, Flushable {
	readonly #fn: EffectFn;
	depHead: DepLink | null = null;
	depTail: DepLink | null = null;
	depCursor: DepLink | null = null;
	#cleanups: Array<() => void> | null = null;
	#state: NodeState = DIRTY;
	#disposed: boolean = false;
	depth = 1;
	queued: boolean = false;

	constructor(fn: EffectFn) {
		this.#fn = fn;
	}

	track(source: ReactiveSource): void {
		trackDepLink(this, source, true);
	}

	mark(state: NodeState): void {
		if (this.#disposed) {
			return;
		}
		if (state > this.#state) {
			this.#state = state;
			enqueueEffect(this);
		}
	}

	flush(): void {
		if (this.#disposed || this.#state === CLEAN) {
			return;
		}
		if (this.#state === CHECK && !hasChangedDepLink(this.depHead)) {
			this.#state = CLEAN;
			return;
		}
		this.run();
	}

	#isDisposed(): boolean {
		return this.#disposed;
	}

	#addCleanup(fn: () => void): void {
		if (this.#isDisposed()) {
			untracked(fn);
			return;
		}
		this.#cleanups ??= [];
		this.#cleanups.push(fn);
	}

	run(): void {
		if (this.#isDisposed()) {
			return;
		}
		this.#runCleanup();
		if (this.#isDisposed()) {
			return;
		}

		this.#state = CLEAN;
		const prevConsumer = activeConsumer;
		const prevRegistrar = activeCleanupRegistrar;
		this.depTail = null;
		this.depCursor = this.depHead;
		activeConsumer = this;
		activeCleanupRegistrar = (fn) => this.#addCleanup(fn);
		ensureKbpSignalTracker();
		let cleanup: unknown;
		try {
			cleanup = this.#fn();
		} finally {
			activeConsumer = prevConsumer;
			activeCleanupRegistrar = prevRegistrar;
			if (this.#disposed) {
				detachAllDepLinks(this);
				this.depHead = null;
				this.depTail = null;
				this.depCursor = null;
			} else {
				trimUnusedLinks(this, true);
				this.depth = computeDepthFromLinks(this.depHead);
			}
		}

		if (typeof cleanup === 'function') {
			this.#addCleanup(cleanup as () => void);
		}
	}

	dispose(): void {
		if (this.#disposed) {
			return;
		}
		this.#disposed = true;
		removePendingEffect(this);
		detachAllDepLinks(this);
		this.depHead = null;
		this.#runCleanup();
	}

	#runCleanup(): void {
		const cleanups = this.#cleanups;
		if (cleanups === null || cleanups.length === 0) {
			return;
		}
		this.#cleanups = null;
		let firstErr: unknown;
		let hasErr = false;
		for (let i = cleanups.length - 1; i >= 0; i -= 1) {
			const fn = cleanups[i];
			if (fn !== undefined) {
				try {
					untracked(fn);
				} catch (err: unknown) {
					if (!hasErr) {
						hasErr = true;
						firstErr = err;
					}
				}
			}
		}
		if (hasErr) {
			throw firstErr;
		}
	}
}

interface KelvaSignalHost {
	scopes?: Map<number, unknown>;
	onSignalChange?: (sigId: number, listener: () => void) => () => void;
	_ts?: (sigId: number, read: () => unknown, subscribe?: (listener: () => void) => () => void, owner?: object) => void;
}

class KbpReactiveSource implements ReactiveSource {
	version = 0;
	depth = 0;
	readonly #sigId: number;
	readonly #ownerMap: Map<number, KbpReactiveSource>;
	#read: () => unknown;
	#subscribe: ((listener: () => void) => () => void) | undefined;
	#lastValue: unknown;
	#initialized: boolean = false;
	readonly #subscribers = new Set<ReactiveSubscriber>();
	#unsub: (() => void) | null = null;

	constructor(sigId: number, read: () => unknown, ownerMap: Map<number, KbpReactiveSource>, subscribe?: (listener: () => void) => () => void) {
		this.#sigId = sigId;
		this.#ownerMap = ownerMap;
		this.#read = read;
		this.#subscribe = subscribe;
	}

	bind(read: () => unknown, subscribe?: (listener: () => void) => () => void): void {
		this.#read = read;
		if (subscribe !== undefined) {
			this.#subscribe = subscribe;
		}
		if (!this.#initialized) {
			this.#lastValue = read();
			this.#initialized = true;
		}
	}

	refresh(): void {
		const next = this.#read();
		if (!this.#initialized) {
			this.#lastValue = next;
			this.#initialized = true;
		} else if (!Object.is(this.#lastValue, next)) {
			this.#lastValue = next;
			this.version += 1;
		}
	}

	addSubscriber(sub: ReactiveSubscriber): void {
		const wasEmpty = this.#subscribers.size === 0;
		this.#subscribers.add(sub);
		if (wasEmpty) {
			if (!this.#ownerMap.has(this.#sigId)) {
				this.#ownerMap.set(this.#sigId, this);
			}
			this.refresh();
			const onChange = (): void => {
				const next = this.#read();
				if (!this.#initialized || !Object.is(this.#lastValue, next)) {
					this.#lastValue = next;
					this.#initialized = true;
					this.version += 1;
					notifySubscribersDirty(this.#subscribers);
				}
			};
			if (this.#subscribe !== undefined) {
				this.#unsub = this.#subscribe(onChange);
			} else {
				const host = (globalThis as { __KELVA__?: KelvaSignalHost }).__KELVA__;
				if (host !== undefined && typeof host.onSignalChange === 'function') {
					this.#unsub = host.onSignalChange(this.#sigId, onChange);
				}
			}
		}
	}

	removeSubscriber(sub: ReactiveSubscriber): void {
		if (!this.#subscribers.delete(sub)) {
			return;
		}
		if (this.#subscribers.size === 0) {
			if (this.#unsub !== null) {
				this.#unsub();
				this.#unsub = null;
			}
			this.#initialized = false;
			this.#lastValue = undefined;
			if (this.#ownerMap.get(this.#sigId) === this) {
				this.#ownerMap.delete(this.#sigId);
			}
		}
	}
}

const kbpSourcesByOwner = new WeakMap<object, Map<number, KbpReactiveSource>>();
const fallbackKbpSources = new Map<number, KbpReactiveSource>();

function trackKbpSignal(sigId: number, read: () => unknown, subscribe?: (listener: () => void) => () => void, owner?: object): void {
	if (activeConsumer === null) {
		return;
	}
	const scopeOwner = owner ?? (globalThis as { __KELVA__?: KelvaSignalHost }).__KELVA__;
	let map: Map<number, KbpReactiveSource>;
	if (scopeOwner !== undefined) {
		let existing = kbpSourcesByOwner.get(scopeOwner);
		if (existing === undefined) {
			existing = new Map<number, KbpReactiveSource>();
			kbpSourcesByOwner.set(scopeOwner, existing);
		}
		map = existing;
	} else {
		map = fallbackKbpSources;
	}
	let source = map.get(sigId);
	if (source === undefined) {
		source = new KbpReactiveSource(sigId, read, map, subscribe);
	}
	source.bind(read, subscribe);
	activeConsumer.track(source);
}

function ensureKbpSignalTracker(): void {
	const g = globalThis as { __KELVA__?: KelvaSignalHost };
	if (g.__KELVA__ !== undefined) {
		g.__KELVA__._ts ??= trackKbpSignal;
	} else {
		g.__KELVA__ = { scopes: new Map<number, unknown>(), _ts: trackKbpSignal };
	}
}

ensureKbpSignalTracker();

export function signal(initialValue: boolean): Signal<boolean>;
export function signal<T>(initialValue: T): Signal<T>;
export function signal<T>(initialValue: T): Signal<T> {
	return new SignalImpl(initialValue);
}

export function ref<E extends Element = Element>(): ElementRef<E> {
	return signal<E | null>(null);
}

export function computed<T>(fn: () => T): ReadonlySignal<T> {
	return new ComputedImpl(fn);
}

export function createEffect(fn: EffectFn): () => void {
	const effect = new EffectNode(fn);
	try {
		effect.run();
	} catch (err: unknown) {
		effect.dispose();
		throw err;
	}
	return () => effect.dispose();
}

export function isSignal(value: unknown): value is ReadonlySignal<unknown> {
	return typeof value === 'object' && value !== null && (value as Record<symbol, unknown>)[SIGNAL_KEY] === true;
}
