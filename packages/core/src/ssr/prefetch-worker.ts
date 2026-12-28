import type { CompiledRoutePattern, PrefetchManifest, PrefetchPriority, WorkerInMessage, WorkerOutMessage } from './prefetch-shared';

import { compileDynamicRoutes, extractChunkId, isConstrainedNetwork, matchDynamicRoute, normalizeChunkBase, normalizeRoutePath, resolveChunkUrl } from './prefetch-shared';

export type { PrefetchManifest, PrefetchPriority, WorkerInMessage, WorkerOutMessage } from './prefetch-shared';

interface WorkerScopeLike {
	addEventListener(type: 'message', listener: (event: MessageEvent<WorkerInMessage>) => void): void;
	postMessage(message: WorkerOutMessage): void;
}

const workerScope = globalThis as unknown as WorkerScopeLike;

let chunkBase = '/_kv/';
let activeBuildHash: number | undefined;
let hasExplicitBuildHash = false;
let manifestUrl = '/_kv/prefetch-manifest.json';
let manifest: PrefetchManifest | null = null;
let manifestPromise: Promise<void> | null = null;
let dynamicRoutes: CompiledRoutePattern[] = [];

const emitted = new Set<string>();
const queues: [Set<string>, Set<string>, Set<string>, Set<string>] = [new Set(), new Set(), new Set(), new Set()];
const deferredSymbols: { readonly symbol: string; readonly priority: PrefetchPriority }[] = [];
const deferredRoutes: { readonly route: string; readonly priority: PrefetchPriority }[] = [];
let flushScheduled = false;

function enqueueUrl(url: string, priority: PrefetchPriority): void {
	if (emitted.has(url)) {
		return;
	}
	for (let p = 0; p < priority; p += 1) {
		if (queues[p]?.has(url)) {
			return;
		}
	}
	for (let p = priority + 1; p < queues.length; p += 1) {
		queues[p]?.delete(url);
	}
	queues[priority]?.add(url);
	scheduleFlush();
}

function expandChunkId(chunkId: string, priority: PrefetchPriority): void {
	const mappedFile = manifest?.chunks?.[chunkId] ?? chunkId;
	const primaryUrl = resolveChunkUrl(mappedFile, chunkBase, activeBuildHash);
	if (primaryUrl !== null) {
		enqueueUrl(primaryUrl, priority);
	}
	const depFiles = manifest?.deps?.[chunkId];
	if (depFiles !== undefined) {
		for (const dep of depFiles) {
			const depUrl = resolveChunkUrl(dep, chunkBase);
			if (depUrl !== null) {
				enqueueUrl(depUrl, priority);
			}
		}
	}
}

function expandRoute(routePath: string, priority: PrefetchPriority): void {
	if (manifest === null) {
		deferredRoutes.push({ route: routePath, priority });
		return;
	}
	const normalized = normalizeRoutePath(routePath);
	const chunkIds = manifest.routes?.[normalized] ?? matchDynamicRoute(dynamicRoutes, normalized);
	if (chunkIds === undefined) {
		return;
	}
	for (const chunkId of chunkIds) {
		expandChunkId(chunkId, priority);
	}
}

function flushQueues(): void {
	flushScheduled = false;
	const constrained = isConstrainedNetwork();
	for (let p = 0 as PrefetchPriority; p < queues.length; p = (p + 1) as PrefetchPriority) {
		const bucket = queues[p];
		if (bucket === undefined || bucket.size === 0) {
			continue;
		}
		if (constrained && p >= 2) {
			bucket.clear();
			continue;
		}
		const batch: string[] = [];
		for (const url of bucket) {
			if (!emitted.has(url)) {
				emitted.add(url);
				batch.push(url);
			}
		}
		bucket.clear();
		if (batch.length > 0) {
			workerScope.postMessage({ type: 'preload', urls: batch, priority: p });
		}
	}
}

function scheduleFlush(): void {
	if (flushScheduled) {
		return;
	}
	flushScheduled = true;
	queueMicrotask(flushQueues);
}

function applyManifest(parsed: PrefetchManifest): void {
	manifest = parsed;
	dynamicRoutes = compileDynamicRoutes(parsed.routes);
	if (!hasExplicitBuildHash && typeof parsed.buildHash === 'number' && parsed.buildHash !== 0) {
		activeBuildHash = parsed.buildHash;
	}
	const pendingSyms = deferredSymbols.splice(0);
	for (const item of pendingSyms) {
		expandChunkId(item.symbol, item.priority);
	}
	const pendingRoutes = deferredRoutes.splice(0);
	for (const item of pendingRoutes) {
		expandRoute(item.route, item.priority);
	}
}

function loadManifest(force = false): void {
	if (!force && (manifest !== null || manifestPromise !== null)) {
		return;
	}
	const targetUrl = activeBuildHash !== undefined ? `${manifestUrl}?v=${activeBuildHash}` : manifestUrl;
	manifestPromise = globalThis
		.fetch(targetUrl, { credentials: 'same-origin', cache: activeBuildHash !== undefined ? 'force-cache' : 'no-cache', priority: 'low' } as RequestInit)
		.then((res) => (res.ok ? (res.json() as Promise<PrefetchManifest>) : null))
		.then((parsed) => {
			if (parsed !== null && typeof parsed === 'object') {
				applyManifest(parsed);
			}
		})
		.catch(() => {})
		.finally(() => {
			manifestPromise = null;
		});
}

workerScope.addEventListener('message', (event: MessageEvent<WorkerInMessage>) => {
	const msg = event.data;
	if (msg === null || typeof msg !== 'object') {
		return;
	}
	if (msg.type === 'init') {
		chunkBase = normalizeChunkBase(msg.chunkBase);
		manifestUrl = msg.manifestUrl ?? `${chunkBase}prefetch-manifest.json`;
		if (msg.buildHash !== undefined) {
			hasExplicitBuildHash = true;
			const nextHash = msg.buildHash !== 0 ? msg.buildHash : undefined;
			if (activeBuildHash !== undefined && activeBuildHash !== nextHash) {
				emitted.clear();
				manifest = null;
				dynamicRoutes = [];
			}
			activeBuildHash = nextHash;
		}
		if (msg.manifest !== undefined && msg.manifest !== null && typeof msg.manifest === 'object') {
			applyManifest(msg.manifest);
		} else {
			loadManifest();
		}
		return;
	}
	if (msg.type === 'reset') {
		queues[2].clear();
		queues[3].clear();
		deferredRoutes.length = 0;
		if (msg.buildHash !== undefined) {
			hasExplicitBuildHash = true;
			const nextHash = msg.buildHash !== 0 ? msg.buildHash : undefined;
			if (activeBuildHash !== undefined && nextHash !== undefined && activeBuildHash !== nextHash) {
				activeBuildHash = nextHash;
				emitted.clear();
				manifest = null;
				dynamicRoutes = [];
				loadManifest(true);
			} else {
				activeBuildHash = nextHash;
			}
		}
		return;
	}
	if (msg.type === 'enqueue') {
		const priority = msg.priority;
		if (isConstrainedNetwork() && priority >= 2) {
			return;
		}
		if (msg.symbols !== undefined) {
			for (const sym of msg.symbols) {
				const chunkId = extractChunkId(sym);
				if (chunkId === null) {
					continue;
				}
				if (manifest === null) {
					if (priority <= 1) {
						const directUrl = resolveChunkUrl(chunkId, chunkBase, activeBuildHash);
						if (directUrl !== null) {
							enqueueUrl(directUrl, priority);
						}
					}
					deferredSymbols.push({ symbol: chunkId, priority });
					loadManifest();
				} else {
					expandChunkId(chunkId, priority);
				}
			}
		}
		if (msg.routes !== undefined) {
			if (manifest === null) {
				loadManifest();
			}
			for (const route of msg.routes) {
				expandRoute(route, priority);
			}
		}
	}
});
