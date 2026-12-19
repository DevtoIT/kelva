use std::collections::HashMap;
use std::sync::{Arc, RwLock};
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

const DEFAULT_MAX_ENTRIES: usize = 1024;
const MAX_ENTRY_RAW_BYTES: usize = 2 * 1024 * 1024;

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
        let layouts = headers
            .get(LAYOUTS_REQUEST_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        Self {
            path_and_query,
            is_stream,
            layouts,
        }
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
    br: Option<Bytes>,
    #[cfg(feature = "compression")]
    zstd: Option<Bytes>,
    #[cfg(feature = "compression")]
    gzip: Option<Bytes>,
}

#[derive(Debug)]
pub enum CacheServeResult {
    Handled(Response<SsrStreamBody>),
    Passthrough(Response<SsrStreamBody>),
}

#[derive(Debug)]
pub struct StaticResponseCache {
    entries: RwLock<HashMap<ResponseCacheKey, Arc<CachedResponse>>>,
    max_entries: usize,
}

impl Default for StaticResponseCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES)
    }
}

impl StaticResponseCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            max_entries,
        }
    }

    pub fn get(
        &self,
        key: &ResponseCacheKey,
        req_headers: &HeaderMap,
        is_head: bool,
    ) -> Option<Response<SsrStreamBody>> {
        if req_headers.contains_key(header::AUTHORIZATION) {
            return None;
        }
        let entry = self
            .entries
            .read()
            .ok()
            .and_then(|guard| guard.get(key).cloned())?;
        if req_headers.contains_key(header::COOKIE) && !entry.explicitly_public {
            return None;
        }
        let now = Instant::now();
        if now >= entry.expires_at {
            if let Ok(mut guard) = self.entries.write()
                && guard.get(key).is_some_and(|e| now >= e.expires_at)
            {
                guard.remove(key);
            }
            return None;
        }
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
        if self.max_entries == 0 || req_headers.contains_key(header::AUTHORIZATION) {
            return CacheServeResult::Passthrough(resp);
        }
        let has_cookie = req_headers.contains_key(header::COOKIE);
        let Some((ttl, explicitly_public)) = extract_cache_ttl(&resp, has_cookie) else {
            return CacheServeResult::Passthrough(resp);
        };

        let (mut parts, body) = resp.into_parts();
        let raw = match body.into_kind() {
            BodyKind::Buffered(raw) if raw.len() <= MAX_ENTRY_RAW_BYTES => raw,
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

        let now = Instant::now();
        if !self.has_capacity_for(&key, now) {
            return CacheServeResult::Passthrough(Response::from_parts(
                parts,
                SsrStreamBody::from_bytes(raw),
            ));
        }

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
        let (br, zstd, gzip) =
            if raw.len() >= MIN_COMPRESS_BYTES && is_compressible_content_type(&parts.headers) {
                let raw_clone = raw.clone();
                tokio::task::spawn_blocking(move || precompress_variants(&raw_clone))
                    .await
                    .unwrap_or((None, None, None))
            } else {
                (None, None, None)
            };

        let expires_at = Instant::now() + ttl;
        let entry = Arc::new(CachedResponse {
            headers: parts.headers,
            etag,
            expires_at,
            explicitly_public,
            raw,
            #[cfg(feature = "compression")]
            br,
            #[cfg(feature = "compression")]
            zstd,
            #[cfg(feature = "compression")]
            gzip,
        });

        if let Ok(mut guard) = self.entries.write() {
            if guard.len() >= self.max_entries && !guard.contains_key(&key) {
                let evict_now = Instant::now();
                guard.retain(|_, existing| evict_now < existing.expires_at);
            }
            if guard.len() < self.max_entries || guard.contains_key(&key) {
                guard.insert(key, Arc::clone(&entry));
            }
        }

        CacheServeResult::Handled(build_cached_response(&entry, req_headers, false))
    }

    fn has_capacity_for(&self, key: &ResponseCacheKey, now: Instant) -> bool {
        if let Ok(guard) = self.entries.read()
            && (guard.len() < self.max_entries || guard.contains_key(key))
        {
            return true;
        }
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|_, existing| now < existing.expires_at);
            return guard.len() < self.max_entries || guard.contains_key(key);
        }
        false
    }
}

#[cfg(feature = "compression")]
fn precompress_variants(raw: &[u8]) -> (Option<Bytes>, Option<Bytes>, Option<Bytes>) {
    let compress_if_smaller = |enc: ContentEncoding| {
        compress_bytes_with_quality(enc, raw, true)
            .filter(|compressed| compressed.len() < raw.len())
            .map(Bytes::from)
    };
    (
        compress_if_smaller(ContentEncoding::Br),
        compress_if_smaller(ContentEncoding::Zstd),
        compress_if_smaller(ContentEncoding::Gzip),
    )
}

fn extract_cache_ttl(resp: &Response<SsrStreamBody>, has_cookie: bool) -> Option<(Duration, bool)> {
    if resp.status() != StatusCode::OK {
        return None;
    }
    let headers = resp.headers();
    if headers.contains_key(header::SET_COOKIE) || headers.contains_key(header::CONTENT_ENCODING) {
        return None;
    }

    let mut s_maxage: Option<u64> = None;
    let mut max_age: Option<u64> = None;
    let mut has_public = false;
    for val in headers.get_all(header::CACHE_CONTROL) {
        let Ok(raw) = val.to_str() else {
            return None;
        };
        for directive in raw.split(',') {
            let d = directive.trim();
            if d.is_empty() {
                continue;
            }
            if d.eq_ignore_ascii_case("no-store")
                || d.eq_ignore_ascii_case("private")
                || d.eq_ignore_ascii_case("no-cache")
            {
                return None;
            }
            if d.eq_ignore_ascii_case("public") {
                has_public = true;
                continue;
            }
            if let Some((name, val_str)) = d.split_once('=') {
                let name = name.trim();
                let val_str = val_str.trim().trim_matches('"');
                if name.eq_ignore_ascii_case("s-maxage") {
                    s_maxage = val_str.parse::<u64>().ok();
                } else if name.eq_ignore_ascii_case("max-age") {
                    max_age = val_str.parse::<u64>().ok();
                }
            }
        }
    }

    let explicitly_public = has_public || s_maxage.is_some();
    if has_cookie && !explicitly_public {
        return None;
    }

    let ttl_secs = s_maxage.or(max_age)?;
    if ttl_secs == 0 {
        return None;
    }

    for val in headers.get_all(header::VARY) {
        let Ok(raw) = val.to_str() else {
            return None;
        };
        for field in raw.split(',') {
            let f = field.trim();
            if f.is_empty() {
                continue;
            }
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

fn build_cached_response(
    entry: &CachedResponse,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response<SsrStreamBody> {
    if matches_if_none_match(req_headers, &entry.etag) {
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
        return resp;
    }

    #[cfg(feature = "compression")]
    let (encoding, bytes) = select_variant(entry, req_headers);
    #[cfg(not(feature = "compression"))]
    let (encoding, bytes): (Option<&'static str>, &Bytes) = (None, &entry.raw);

    let body = if is_head {
        SsrStreamBody::empty()
    } else {
        SsrStreamBody::from_bytes(bytes.clone())
    };
    let mut resp = Response::new(body);
    *resp.headers_mut() = entry.headers.clone();
    if let Some(enc) = encoding {
        resp.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
    resp
}

#[cfg(feature = "compression")]
fn select_variant<'a>(
    entry: &'a CachedResponse,
    req_headers: &HeaderMap,
) -> (Option<&'static str>, &'a Bytes) {
    for enc in preferred_encodings(req_headers) {
        let variant = match enc {
            ContentEncoding::Br => entry.br.as_ref(),
            ContentEncoding::Zstd => entry.zstd.as_ref(),
            ContentEncoding::Gzip => entry.gzip.as_ref(),
        };
        if let Some(bytes) = variant {
            return (Some(enc.header_value()), bytes);
        }
    }
    (None, &entry.raw)
}
