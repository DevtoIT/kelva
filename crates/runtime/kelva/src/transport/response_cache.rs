use std::collections::HashMap;
use std::hash::{Hash, Hasher};
#[cfg(feature = "compression")]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{self, HeaderName};
use http::{HeaderMap, HeaderValue, Response, StatusCode, Uri};

use crate::transport::body::{BodyKind, SsrStreamBody};
use crate::transport::compression::ensure_vary_accept_encoding;
#[cfg(feature = "compression")]
use crate::transport::compression::{
    ContentEncoding, MIN_COMPRESS_BYTES, compress_bytes_with_quality, is_compressible_content_type,
    preferred_encodings,
};
use crate::transport::cookie::{LAYOUTS_REQUEST_HEADER, is_stream_request};
use crate::transport::static_files::{bytes_weak_etag, matches_if_none_match};

pub const DEFAULT_RESPONSE_CACHE_MAX_ENTRIES: usize = 1024;
pub const DEFAULT_RESPONSE_CACHE_MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_RESPONSE_CACHE_MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

const SHARD_COUNT: usize = 16;
#[cfg(feature = "compression")]
const OFFLOAD_FAST_COMPRESS_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseCacheConfig {
    pub max_entries: usize,
    pub max_entry_bytes: usize,
    pub max_total_bytes: usize,
}

impl Default for ResponseCacheConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseCacheConfig {
    pub const fn new() -> Self {
        Self {
            max_entries: DEFAULT_RESPONSE_CACHE_MAX_ENTRIES,
            max_entry_bytes: DEFAULT_RESPONSE_CACHE_MAX_ENTRY_BYTES,
            max_total_bytes: DEFAULT_RESPONSE_CACHE_MAX_TOTAL_BYTES,
        }
    }

    pub const fn disabled() -> Self {
        Self {
            max_entries: 0,
            max_entry_bytes: 0,
            max_total_bytes: 0,
        }
    }

    #[must_use]
    pub const fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    #[must_use]
    pub const fn with_max_entry_bytes(mut self, max_entry_bytes: usize) -> Self {
        self.max_entry_bytes = max_entry_bytes;
        self
    }

    #[must_use]
    pub const fn with_max_total_bytes(mut self, max_total_bytes: usize) -> Self {
        self.max_total_bytes = max_total_bytes;
        self
    }

    const fn is_disabled(self) -> bool {
        self.max_entries == 0 || self.max_entry_bytes == 0 || self.max_total_bytes == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResponseCacheKey {
    pub path_and_query: String,
    pub is_stream: bool,
    pub layouts: String,
}

impl ResponseCacheKey {
    pub fn from_request(uri: &Uri, headers: &HeaderMap) -> Self {
        let path_and_query = uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |pq| pq.as_str().to_owned());
        let is_stream = is_stream_request(headers);
        let layouts = if is_stream {
            headers
                .get(LAYOUTS_REQUEST_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned()
        } else {
            String::new()
        };
        Self {
            path_and_query,
            is_stream,
            layouts,
        }
    }

    fn shard_index(&self) -> usize {
        let mut h = FnvHasher(0xcbf2_9ce4_8422_2325);
        self.hash(&mut h);
        (h.finish() as usize) & (SHARD_COUNT - 1)
    }
}

struct FnvHasher(u64);

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[cfg(feature = "compression")]
#[derive(Debug, Default)]
struct PrecompressedVariants {
    br: Option<Bytes>,
    zstd: Option<Bytes>,
    gzip: Option<Bytes>,
}

#[cfg(feature = "compression")]
impl PrecompressedVariants {
    fn total_bytes(&self) -> usize {
        self.br.as_ref().map_or(0, Bytes::len)
            + self.zstd.as_ref().map_or(0, Bytes::len)
            + self.gzip.as_ref().map_or(0, Bytes::len)
    }
}

#[derive(Debug)]
struct CachedResponse {
    headers: HeaderMap,
    etag: String,
    expires_at: Instant,
    explicitly_public: bool,
    raw: Bytes,
    #[cfg(feature = "compression")]
    compressible: bool,
    #[cfg(feature = "compression")]
    variants: OnceLock<PrecompressedVariants>,
}

#[derive(Debug)]
struct LruNode {
    key: ResponseCacheKey,
    entry: Arc<CachedResponse>,
    prev: Option<usize>,
    next: Option<usize>,
    last_access: u64,
    accounted_bytes: usize,
}

#[derive(Debug, Default)]
struct CacheShard {
    nodes: Vec<Option<LruNode>>,
    free_list: Vec<usize>,
    index: HashMap<ResponseCacheKey, usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl CacheShard {
    fn attach_front(&mut self, idx: usize) {
        let old_head = self.head;
        if let Some(node) = self.nodes[idx].as_mut() {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(h) = old_head
            && let Some(head_node) = self.nodes[h].as_mut()
        {
            head_node.prev = Some(idx);
        }
        self.head = Some(idx);
        self.tail.get_or_insert(idx);
    }

    fn detach(&mut self, idx: usize) {
        let Some(node) = self.nodes[idx].as_mut() else {
            return;
        };
        let (prev, next) = (node.prev.take(), node.next.take());
        if let Some(p) = prev {
            if let Some(pn) = self.nodes[p].as_mut() {
                pn.next = next;
            }
        } else if self.head == Some(idx) {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(nn) = self.nodes[n].as_mut() {
                nn.prev = prev;
            }
        } else if self.tail == Some(idx) {
            self.tail = prev;
        }
    }

    fn move_to_front(&mut self, idx: usize, tick: u64) {
        if let Some(node) = self.nodes[idx].as_mut() {
            node.last_access = tick;
        }
        if self.head != Some(idx) {
            self.detach(idx);
            self.attach_front(idx);
        }
    }

    fn remove_idx(&mut self, idx: usize) -> Option<LruNode> {
        self.detach(idx);
        let node = self.nodes[idx].take()?;
        self.index.remove(&node.key);
        self.free_list.push(idx);
        Some(node)
    }

    fn pop_tail(&mut self) -> Option<LruNode> {
        self.remove_idx(self.tail?)
    }

    fn peek_tail_meta(&self) -> Option<(u64, Instant)> {
        let node = self.nodes[self.tail?].as_ref()?;
        Some((node.last_access, node.entry.expires_at))
    }

    fn evict_expired(&mut self, now: Instant) -> (usize, usize) {
        let expired: Vec<usize> = self
            .index
            .values()
            .copied()
            .filter(|&i| {
                self.nodes[i]
                    .as_ref()
                    .is_some_and(|n| now >= n.entry.expires_at)
            })
            .collect();
        let (mut count, mut bytes) = (0, 0);
        for idx in expired {
            if let Some(node) = self.remove_idx(idx) {
                count += 1;
                bytes += node.accounted_bytes;
            }
        }
        (count, bytes)
    }

    fn insert_or_replace(
        &mut self,
        key: ResponseCacheKey,
        entry: Arc<CachedResponse>,
        accounted_bytes: usize,
        tick: u64,
    ) -> (isize, isize) {
        if let Some(&idx) = self.index.get(&key) {
            let old_bytes = self.nodes[idx].as_ref().map_or(0, |n| n.accounted_bytes);
            if let Some(node) = self.nodes[idx].as_mut() {
                node.entry = entry;
                node.accounted_bytes = accounted_bytes;
            }
            self.move_to_front(idx, tick);
            return (0, accounted_bytes as isize - old_bytes as isize);
        }
        let node = LruNode {
            key: key.clone(),
            entry,
            prev: None,
            next: None,
            last_access: tick,
            accounted_bytes,
        };
        let idx = if let Some(free) = self.free_list.pop() {
            self.nodes[free] = Some(node);
            free
        } else {
            self.nodes.push(Some(node));
            self.nodes.len() - 1
        };
        self.index.insert(key, idx);
        self.attach_front(idx);
        (1, accounted_bytes as isize)
    }
}

fn adjust_atomic(atom: &AtomicUsize, delta: isize) {
    if delta > 0 {
        atom.fetch_add(delta as usize, Ordering::Relaxed);
    } else if delta < 0 {
        let sub = delta.unsigned_abs();
        let _ = atom.try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
            Some(cur.saturating_sub(sub))
        });
    }
}

#[derive(Debug)]
struct CacheInner {
    config: ResponseCacheConfig,
    shards: [Mutex<CacheShard>; SHARD_COUNT],
    total_entries: AtomicUsize,
    total_bytes: AtomicUsize,
    access_clock: AtomicU64,
    #[cfg(feature = "compression")]
    precompress_sem: Arc<tokio::sync::Semaphore>,
}

impl CacheInner {
    fn new(config: ResponseCacheConfig) -> Self {
        #[cfg(feature = "compression")]
        let permits = std::thread::available_parallelism()
            .map_or(2, std::num::NonZeroUsize::get)
            .clamp(2, 8);
        Self {
            config,
            shards: std::array::from_fn(|_| Mutex::new(CacheShard::default())),
            total_entries: AtomicUsize::new(0),
            total_bytes: AtomicUsize::new(0),
            access_clock: AtomicU64::new(1),
            #[cfg(feature = "compression")]
            precompress_sem: Arc::new(tokio::sync::Semaphore::new(permits)),
        }
    }

    fn next_tick(&self) -> u64 {
        self.access_clock.fetch_add(1, Ordering::Relaxed)
    }

    fn adjust_totals(&self, entry_delta: isize, byte_delta: isize) {
        adjust_atomic(&self.total_entries, entry_delta);
        adjust_atomic(&self.total_bytes, byte_delta);
    }

    fn lock_shard(&self, idx: usize) -> std::sync::MutexGuard<'_, CacheShard> {
        self.shards[idx]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn evict_shard_expired(&self, shard: &mut CacheShard, now: Instant) {
        let (e, b) = shard.evict_expired(now);
        if e > 0 || b > 0 {
            self.adjust_totals(-(e as isize), -(b as isize));
        }
    }

    fn enforce_limits(&self, preferred_shard: usize, now: Instant) {
        let (max_entries, max_bytes) = (self.config.max_entries, self.config.max_total_bytes);
        let over_limit = || {
            self.total_entries.load(Ordering::Relaxed) > max_entries
                || self.total_bytes.load(Ordering::Relaxed) > max_bytes
        };
        if !over_limit() {
            return;
        }
        {
            let mut shard = self.lock_shard(preferred_shard);
            self.evict_shard_expired(&mut shard, now);
            if max_entries >= SHARD_COUNT {
                let fair_cap = max_entries.div_ceil(SHARD_COUNT);
                while shard.index.len() > fair_cap {
                    let Some(removed) = shard.pop_tail() else {
                        break;
                    };
                    self.adjust_totals(-1, -(removed.accounted_bytes as isize));
                }
            }
        }
        while over_limit() {
            let (mut victim, mut oldest, mut expired_shard) = (None, u64::MAX, None);
            for idx in 0..SHARD_COUNT {
                if let Some((tick, exp)) = self.lock_shard(idx).peek_tail_meta() {
                    if now >= exp {
                        expired_shard = Some(idx);
                        break;
                    }
                    if tick < oldest {
                        oldest = tick;
                        victim = Some(idx);
                    }
                }
            }
            if let Some(exp_idx) = expired_shard {
                self.evict_shard_expired(&mut self.lock_shard(exp_idx), now);
                continue;
            }
            let Some(victim_idx) = victim else {
                break;
            };
            if let Some(removed) = self.lock_shard(victim_idx).pop_tail() {
                self.adjust_totals(-1, -(removed.accounted_bytes as isize));
            }
        }
    }
}

#[derive(Debug)]
pub enum CacheServeResult {
    Handled(Response<SsrStreamBody>),
    Passthrough(Response<SsrStreamBody>),
}

#[derive(Debug, Clone)]
pub struct StaticResponseCache {
    inner: Arc<CacheInner>,
}

impl Default for StaticResponseCache {
    fn default() -> Self {
        Self::with_config(ResponseCacheConfig::default())
    }
}

impl StaticResponseCache {
    pub fn new(max_entries: usize) -> Self {
        Self::with_config(if max_entries == 0 {
            ResponseCacheConfig::disabled()
        } else {
            ResponseCacheConfig::default().with_max_entries(max_entries)
        })
    }

    pub fn with_config(config: ResponseCacheConfig) -> Self {
        Self {
            inner: Arc::new(CacheInner::new(config)),
        }
    }

    pub fn disabled() -> Self {
        Self::with_config(ResponseCacheConfig::disabled())
    }

    pub fn config(&self) -> ResponseCacheConfig {
        self.inner.config
    }

    pub fn len(&self) -> usize {
        self.inner.total_entries.load(Ordering::Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn total_bytes(&self) -> usize {
        self.inner.total_bytes.load(Ordering::Relaxed)
    }

    pub fn clear(&self) {
        for idx in 0..SHARD_COUNT {
            let mut shard = self.inner.lock_shard(idx);
            let entries = shard.index.len();
            let bytes: usize = shard
                .nodes
                .iter()
                .filter_map(Option::as_ref)
                .map(|n| n.accounted_bytes)
                .sum();
            *shard = CacheShard::default();
            if entries > 0 || bytes > 0 {
                self.inner
                    .adjust_totals(-(entries as isize), -(bytes as isize));
            }
        }
    }

    pub fn get(
        &self,
        key: &ResponseCacheKey,
        req_headers: &HeaderMap,
        is_head: bool,
    ) -> Option<Response<SsrStreamBody>> {
        if self.inner.config.is_disabled() || req_headers.contains_key(header::AUTHORIZATION) {
            return None;
        }
        let now = Instant::now();
        let entry = {
            let mut shard = self.inner.lock_shard(key.shard_index());
            let idx = *shard.index.get(key)?;
            let node = shard.nodes[idx].as_ref()?;
            if now >= node.entry.expires_at {
                if let Some(removed) = shard.remove_idx(idx) {
                    self.inner
                        .adjust_totals(-1, -(removed.accounted_bytes as isize));
                }
                return None;
            }
            if req_headers.contains_key(header::COOKIE) && !node.entry.explicitly_public {
                return None;
            }
            let cloned = Arc::clone(&node.entry);
            shard.move_to_front(idx, self.inner.next_tick());
            cloned
        };
        Some(build_cached_response(&entry, req_headers, is_head))
    }

    #[cfg_attr(
        not(feature = "compression"),
        allow(clippy::unused_async, clippy::unused_async_trait_impl)
    )]
    pub async fn try_cache_and_serve(
        &self,
        key: ResponseCacheKey,
        resp: Response<SsrStreamBody>,
        req_headers: &HeaderMap,
    ) -> CacheServeResult {
        let config = self.inner.config;
        if config.is_disabled() || req_headers.contains_key(header::AUTHORIZATION) {
            return CacheServeResult::Passthrough(resp);
        }
        let has_cookie = req_headers.contains_key(header::COOKIE);
        let now = Instant::now();
        let Some((ttl, explicitly_public)) = extract_cache_ttl(&resp, has_cookie) else {
            return CacheServeResult::Passthrough(resp);
        };
        let Some(expires_at) = now.checked_add(ttl) else {
            return CacheServeResult::Passthrough(resp);
        };

        let (mut parts, body) = resp.into_parts();
        let max_allowed = config.max_entry_bytes.min(config.max_total_bytes);
        let raw = match body.into_kind() {
            BodyKind::Buffered(raw) if raw.len() <= max_allowed => raw,
            BodyKind::Buffered(raw) => {
                return CacheServeResult::Passthrough(Response::from_parts(
                    parts,
                    SsrStreamBody::from_bytes(raw),
                ));
            }
            BodyKind::Empty => {
                return CacheServeResult::Passthrough(Response::from_parts(
                    parts,
                    SsrStreamBody::empty(),
                ));
            }
            BodyKind::Stream(rx) => {
                return CacheServeResult::Passthrough(Response::from_parts(
                    parts,
                    SsrStreamBody::new(rx),
                ));
            }
        };

        ensure_vary_accept_encoding(&mut parts.headers);
        parts.headers.remove(header::CONTENT_LENGTH);
        let etag = parts
            .headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map_or_else(|| bytes_weak_etag(&raw, None), str::to_owned);
        if !parts.headers.contains_key(header::ETAG)
            && let Ok(val) = HeaderValue::from_str(&etag)
        {
            parts.headers.insert(header::ETAG, val);
        }

        #[cfg(feature = "compression")]
        let compressible =
            raw.len() >= MIN_COMPRESS_BYTES && is_compressible_content_type(&parts.headers);
        let raw_len = raw.len();
        let entry = Arc::new(CachedResponse {
            headers: parts.headers,
            etag,
            expires_at,
            explicitly_public,
            raw,
            #[cfg(feature = "compression")]
            compressible,
            #[cfg(feature = "compression")]
            variants: OnceLock::new(),
        });

        let shard_idx = key.shard_index();
        let (ed, bd) = self.inner.lock_shard(shard_idx).insert_or_replace(
            key.clone(),
            Arc::clone(&entry),
            raw_len,
            self.inner.next_tick(),
        );
        self.inner.adjust_totals(ed, bd);
        self.inner.enforce_limits(shard_idx, now);

        #[cfg(feature = "compression")]
        if compressible {
            spawn_background_precompression(
                Arc::downgrade(&self.inner),
                Arc::downgrade(&entry),
                key,
                shard_idx,
                Arc::clone(&self.inner.precompress_sem),
            );
        }

        CacheServeResult::Handled(
            build_cached_response_async(
                &entry,
                req_headers,
                false,
                #[cfg(feature = "compression")]
                &self.inner.precompress_sem,
            )
            .await,
        )
    }
}

#[cfg(feature = "compression")]
fn spawn_background_precompression(
    weak_cache: std::sync::Weak<CacheInner>,
    weak_entry: std::sync::Weak<CachedResponse>,
    key: ResponseCacheKey,
    shard_idx: usize,
    sem: Arc<tokio::sync::Semaphore>,
) {
    let (Ok(handle), Ok(permit)) = (
        tokio::runtime::Handle::try_current(),
        sem.try_acquire_owned(),
    ) else {
        return;
    };
    handle.spawn(async move {
        let _permit = permit;
        let Some(raw_clone) = weak_entry.upgrade().map(|e| e.raw.clone()) else {
            return;
        };
        let weak_job = weak_entry.clone();
        let Ok(Some(variants)) = tokio::task::spawn_blocking(move || {
            let compress = |enc: ContentEncoding| {
                (weak_job.strong_count() > 0).then(|| {
                    compress_bytes_with_quality(enc, &raw_clone, true)
                        .filter(|c| c.len() < raw_clone.len())
                        .map(Bytes::from)
                })
            };
            Some(PrecompressedVariants {
                br: compress(ContentEncoding::Br)?,
                zstd: compress(ContentEncoding::Zstd)?,
                gzip: compress(ContentEncoding::Gzip)?,
            })
        })
        .await
        else {
            return;
        };
        let Some(entry) = weak_entry.upgrade() else {
            return;
        };
        let added = variants.total_bytes();
        let _ = entry.variants.set(variants);
        if added > 0
            && let Some(cache) = weak_cache.upgrade()
        {
            let matched = {
                let mut shard = cache.lock_shard(shard_idx);
                if let Some(&idx) = shard.index.get(&key)
                    && let Some(node) = shard.nodes[idx].as_mut()
                    && Arc::ptr_eq(&node.entry, &entry)
                {
                    node.accounted_bytes = node.accounted_bytes.saturating_add(added);
                    cache.adjust_totals(0, added as isize);
                    true
                } else {
                    false
                }
            };
            if matched {
                cache.enforce_limits(shard_idx, Instant::now());
            }
        }
    });
}

fn extract_cache_ttl(resp: &Response<SsrStreamBody>, has_cookie: bool) -> Option<(Duration, bool)> {
    let headers = resp.headers();
    if resp.status() != StatusCode::OK
        || headers.contains_key(header::SET_COOKIE)
        || headers.contains_key(header::CONTENT_ENCODING)
    {
        return None;
    }
    let (mut s_maxage, mut max_age, mut has_public) = (None, None, false);
    for val in headers.get_all(header::CACHE_CONTROL) {
        for raw_dir in val.to_str().ok()?.split(',') {
            let d = raw_dir.trim();
            if d.is_empty() {
                continue;
            }
            let (name, val_opt) = d.split_once('=').map_or((d, None), |(k, v)| {
                (k.trim(), Some(v.trim().trim_matches('"')))
            });
            if name.eq_ignore_ascii_case("no-store")
                || name.eq_ignore_ascii_case("private")
                || name.eq_ignore_ascii_case("no-cache")
            {
                return None;
            }
            if name.eq_ignore_ascii_case("public") && val_opt.is_none() {
                has_public = true;
            } else if let Some(v) = val_opt {
                if name.eq_ignore_ascii_case("s-maxage") {
                    s_maxage = v.parse::<u64>().ok();
                } else if name.eq_ignore_ascii_case("max-age") {
                    max_age = v.parse::<u64>().ok();
                }
            }
        }
    }
    let explicitly_public = has_public || s_maxage.is_some();
    if has_cookie && !explicitly_public {
        return None;
    }
    let ttl_secs = s_maxage.or(max_age).filter(|&s| s > 0)?;
    for val in headers.get_all(header::VARY) {
        for f in val
            .to_str()
            .ok()?
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !f.eq_ignore_ascii_case("accept-encoding")
                && !f.eq_ignore_ascii_case("x-kelva-stream")
                && !f.eq_ignore_ascii_case("x-kelva-layouts")
            {
                return None;
            }
        }
    }
    Some((Duration::from_secs(ttl_secs), explicitly_public))
}

fn build_not_modified_response(entry: &CachedResponse) -> Response<SsrStreamBody> {
    let mut resp = Response::new(SsrStreamBody::empty());
    *resp.status_mut() = StatusCode::NOT_MODIFIED;
    for name in [
        header::ETAG,
        header::CACHE_CONTROL,
        header::VARY,
        header::LINK,
        header::X_CONTENT_TYPE_OPTIONS,
        header::REFERRER_POLICY,
        header::X_FRAME_OPTIONS,
        HeaderName::from_static("cross-origin-opener-policy"),
        header::STRICT_TRANSPORT_SECURITY,
        header::CONTENT_SECURITY_POLICY,
    ] {
        for val in entry.headers.get_all(&name) {
            resp.headers_mut().append(name.clone(), val.clone());
        }
    }
    resp
}

fn finalize_variant_response(
    entry: &CachedResponse,
    encoding: Option<&'static str>,
    bytes: Bytes,
    is_head: bool,
) -> Response<SsrStreamBody> {
    let len = bytes.len();
    let mut resp = Response::new(if is_head {
        SsrStreamBody::empty()
    } else {
        SsrStreamBody::from_bytes(bytes)
    });
    *resp.headers_mut() = entry.headers.clone();
    if let Some(enc) = encoding {
        resp.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    resp
}

fn build_cached_response(
    entry: &CachedResponse,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response<SsrStreamBody> {
    if matches_if_none_match(req_headers, &entry.etag) {
        return build_not_modified_response(entry);
    }
    #[cfg(feature = "compression")]
    let (enc, bytes) = select_precompressed_or(entry, req_headers, |enc| {
        (!is_head && entry.raw.len() < OFFLOAD_FAST_COMPRESS_BYTES)
            .then(|| compress_bytes_with_quality(enc, &entry.raw, false))
            .flatten()
    });
    #[cfg(not(feature = "compression"))]
    let (enc, bytes): (Option<&'static str>, Bytes) = (None, entry.raw.clone());
    finalize_variant_response(entry, enc, bytes, is_head)
}

#[cfg_attr(not(feature = "compression"), allow(clippy::unused_async))]
async fn build_cached_response_async(
    entry: &CachedResponse,
    req_headers: &HeaderMap,
    is_head: bool,
    #[cfg(feature = "compression")] sem: &Arc<tokio::sync::Semaphore>,
) -> Response<SsrStreamBody> {
    if matches_if_none_match(req_headers, &entry.etag) {
        return build_not_modified_response(entry);
    }
    #[cfg(feature = "compression")]
    let (enc, bytes) = if let Some(variants) = entry.variants.get() {
        pick_precompressed(variants, req_headers, &entry.raw)
    } else if entry.compressible
        && let Some(&enc) = preferred_encodings(req_headers).first()
    {
        let compressed = if entry.raw.len() >= OFFLOAD_FAST_COMPRESS_BYTES {
            if let Ok(permit) = Arc::clone(sem).try_acquire_owned() {
                let raw = entry.raw.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    compress_bytes_with_quality(enc, &raw, false)
                })
                .await
                .ok()
                .flatten()
            } else {
                None
            }
        } else {
            compress_bytes_with_quality(enc, &entry.raw, false)
        };
        match compressed.filter(|c| c.len() < entry.raw.len()) {
            Some(c) => (Some(enc.header_value()), Bytes::from(c)),
            None => (None, entry.raw.clone()),
        }
    } else {
        (None, entry.raw.clone())
    };
    #[cfg(not(feature = "compression"))]
    let (enc, bytes): (Option<&'static str>, Bytes) = (None, entry.raw.clone());
    finalize_variant_response(entry, enc, bytes, is_head)
}

#[cfg(feature = "compression")]
fn pick_precompressed(
    variants: &PrecompressedVariants,
    req_headers: &HeaderMap,
    raw: &Bytes,
) -> (Option<&'static str>, Bytes) {
    for enc in preferred_encodings(req_headers) {
        let v = match enc {
            ContentEncoding::Br => variants.br.as_ref(),
            ContentEncoding::Zstd => variants.zstd.as_ref(),
            ContentEncoding::Gzip => variants.gzip.as_ref(),
        };
        if let Some(bytes) = v {
            return (Some(enc.header_value()), bytes.clone());
        }
    }
    (None, raw.clone())
}

#[cfg(feature = "compression")]
fn select_precompressed_or(
    entry: &CachedResponse,
    req_headers: &HeaderMap,
    fast_compress: impl FnOnce(ContentEncoding) -> Option<Vec<u8>>,
) -> (Option<&'static str>, Bytes) {
    if let Some(variants) = entry.variants.get() {
        return pick_precompressed(variants, req_headers, &entry.raw);
    }
    if entry.compressible
        && let Some(&enc) = preferred_encodings(req_headers).first()
        && let Some(c) = fast_compress(enc).filter(|c| c.len() < entry.raw.len())
    {
        return (Some(enc.header_value()), Bytes::from(c));
    }
    (None, entry.raw.clone())
}
