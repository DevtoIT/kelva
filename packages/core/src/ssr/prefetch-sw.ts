interface SwExtendableEvent extends Event {
	waitUntil(promise: Promise<unknown>): void;
}

interface SwFetchEvent extends SwExtendableEvent {
	readonly request: Request;
	respondWith(response: Promise<Response> | Response): void;
}

interface SwMessageEvent extends SwExtendableEvent {
	readonly data: unknown;
}

interface SwScopeLike {
	readonly location: Location;
	readonly caches: CacheStorage;
	readonly clients: { claim(): Promise<void> };
	skipWaiting(): Promise<void>;
	addEventListener(type: 'install', listener: (event: SwExtendableEvent) => void): void;
	addEventListener(type: 'activate', listener: (event: SwExtendableEvent) => void): void;
	addEventListener(type: 'fetch', listener: (event: SwFetchEvent) => void): void;
	addEventListener(type: 'message', listener: (event: SwMessageEvent) => void): void;
}

interface SwWarmMessage {
	readonly type: 'warm';
	readonly urls?: readonly string[];
	readonly buildHash?: number;
	readonly chunkBase?: string;
}

const CACHE_PREFIX = 'kelva-chunks-';
const MAX_WARM_CONCURRENCY = 4;
const sw = globalThis as unknown as SwScopeLike;

function normalizeChunkBase(base: string): string {
	if (base.length === 0) {
		return '/_kv/';
	}
	return base.endsWith('/') ? base : `${base}/`;
}

function initFromLocation(): { chunkBase: string; cacheName: string | null } {
	try {
		const url = new URL(sw.location.href);
		const rawBase = url.searchParams.get('base');
		const base = rawBase !== null && rawBase.length > 0 ? normalizeChunkBase(rawBase) : '/_kv/';
		const rawVersion = url.searchParams.get('v');
		const cacheName = rawVersion !== null && rawVersion.length > 0 && rawVersion !== '0' ? `${CACHE_PREFIX}${rawVersion}` : null;
		return { chunkBase: base, cacheName };
	} catch {
		return { chunkBase: '/_kv/', cacheName: null };
	}
}

const initial = initFromLocation();
let chunkBase = initial.chunkBase;
let activeCacheName: string | null = initial.cacheName;
let cacheRecoveryPromise: Promise<string> | null = null;
const inflightWarm = new Set<string>();

async function resolveActiveCacheName(): Promise<string> {
	if (activeCacheName !== null) {
		return activeCacheName;
	}
	if (cacheRecoveryPromise === null) {
		cacheRecoveryPromise = sw.caches
			.keys()
			.then((names) => {
				const existing = names.find((name) => name.startsWith(CACHE_PREFIX) && name !== `${CACHE_PREFIX}default`);
				activeCacheName = existing ?? `${CACHE_PREFIX}default`;
				return activeCacheName;
			})
			.catch(() => {
				activeCacheName = `${CACHE_PREFIX}default`;
				return activeCacheName;
			})
			.finally(() => {
				cacheRecoveryPromise = null;
			});
	}
	return cacheRecoveryPromise;
}

function isCacheableChunkPath(pathname: string): boolean {
	if (!pathname.startsWith(chunkBase) || !pathname.endsWith('.js')) {
		return false;
	}
	const file = pathname.slice(chunkBase.length);
	return file !== 'prefetch-sw.js' && file !== 'prefetch-worker.js' && !file.startsWith('prefetch-worker.');
}

async function purgeStaleCaches(keepName: string): Promise<void> {
	const names = await sw.caches.keys();
	await Promise.all(names.filter((name) => name.startsWith(CACHE_PREFIX) && name !== keepName).map((name) => sw.caches.delete(name)));
}

async function warmUrls(urls: readonly string[]): Promise<void> {
	const cacheName = await resolveActiveCacheName();
	const cache = await sw.caches.open(cacheName);
	const pending: string[] = [];
	for (const raw of urls) {
		try {
			const url = new URL(raw, sw.location.origin);
			if (url.origin !== sw.location.origin || !isCacheableChunkPath(url.pathname)) {
				continue;
			}
			const href = url.href;
			if (!inflightWarm.has(href)) {
				pending.push(href);
			}
		} catch {}
	}

	let cursor = 0;
	const worker = async (): Promise<void> => {
		while (cursor < pending.length) {
			const href = pending[cursor];
			cursor += 1;
			if (href === undefined || inflightWarm.has(href)) {
				continue;
			}
			inflightWarm.add(href);
			try {
				const existing = await cache.match(href);
				if (existing !== undefined) {
					continue;
				}
				const req = new Request(href, { credentials: 'same-origin', mode: 'cors' });
				const res = await globalThis.fetch(req);
				if (res.ok && res.status === 200) {
					await cache.put(req, res.clone());
				}
			} catch {
				// Ignore transient network errors during speculative warming.
			} finally {
				inflightWarm.delete(href);
			}
		}
	};

	const count = Math.min(MAX_WARM_CONCURRENCY, pending.length);
	await Promise.all(Array.from({ length: count }, () => worker()));
}

sw.addEventListener('install', (event) => {
	event.waitUntil(sw.skipWaiting());
});

sw.addEventListener('activate', (event) => {
	event.waitUntil(
		(async () => {
			await sw.clients.claim();
			const keepName = await resolveActiveCacheName();
			await purgeStaleCaches(keepName);
		})(),
	);
});

sw.addEventListener('message', (event) => {
	const msg = event.data as SwWarmMessage | null;
	if (msg === null || typeof msg !== 'object' || msg.type !== 'warm') {
		return;
	}
	if (typeof msg.chunkBase === 'string' && msg.chunkBase.length > 0) {
		chunkBase = normalizeChunkBase(msg.chunkBase);
	}
	const tasks: Promise<unknown>[] = [];
	if (typeof msg.buildHash === 'number' && msg.buildHash !== 0) {
		const nextName = `${CACHE_PREFIX}${msg.buildHash}`;
		if (nextName !== activeCacheName) {
			activeCacheName = nextName;
			tasks.push(purgeStaleCaches(nextName));
		}
	}
	if (Array.isArray(msg.urls) && msg.urls.length > 0) {
		tasks.push(warmUrls(msg.urls));
	}
	if (tasks.length > 0) {
		event.waitUntil(Promise.all(tasks));
	}
});

sw.addEventListener('fetch', (event) => {
	const req = event.request;
	if (req.method !== 'GET') {
		return;
	}
	let url: URL;
	try {
		url = new URL(req.url);
	} catch {
		return;
	}
	if (url.origin !== sw.location.origin || !isCacheableChunkPath(url.pathname)) {
		return;
	}

	event.respondWith(
		(async () => {
			const cacheName = await resolveActiveCacheName();
			const cache = await sw.caches.open(cacheName);
			const cached = await cache.match(req);
			if (cached !== undefined) {
				return cached;
			}
			const res = await globalThis.fetch(req);
			if (res.ok && res.status === 200) {
				event.waitUntil(cache.put(req, res.clone()).catch(() => {}));
			}
			return res;
		})(),
	);
});
