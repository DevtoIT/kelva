use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use crate::route::percent_decode_segment;
use crate::transport::body::SsrStreamBody;
use crate::transport::compression::{ContentEncoding, preferred_encodings};
use crate::transport::response::status_response;

const CACHE_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const CACHE_NO_CACHE: &str = "no-cache";
const STREAM_THRESHOLD_BYTES: u64 = 256 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct StaticDir {
    root: PathBuf,
    canonical_root: Arc<OnceLock<PathBuf>>,
}

impl StaticDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            canonical_root: Arc::new(OnceLock::new()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn serve_async(
        &self,
        prefix: &str,
        method: &Method,
        req_path: &str,
    ) -> Option<Response<SsrStreamBody>> {
        let empty = HeaderMap::new();
        self.serve_async_with_headers(prefix, method, req_path, &empty)
            .await
    }

    pub async fn serve_async_with_headers(
        &self,
        prefix: &str,
        method: &Method,
        req_path: &str,
        req_headers: &HeaderMap,
    ) -> Option<Response<SsrStreamBody>> {
        self.serve_inner(prefix, method, req_path, req_headers, false)
            .await
    }

    pub async fn serve_root_async_with_headers(
        &self,
        method: &Method,
        req_path: &str,
        req_headers: &HeaderMap,
    ) -> Option<Response<SsrStreamBody>> {
        self.serve_inner("/", method, req_path, req_headers, true)
            .await
    }

    async fn serve_inner(
        &self,
        prefix: &str,
        method: &Method,
        req_path: &str,
        req_headers: &HeaderMap,
        fallthrough_on_miss: bool,
    ) -> Option<Response<SsrStreamBody>> {
        let (rel, head_only) = match prepare_static_request(prefix, method, req_path)? {
            StaticRequest::Ready { rel, head_only } => (rel, head_only),
            StaticRequest::Respond(resp) => {
                return if fallthrough_on_miss {
                    None
                } else {
                    Some(resp)
                };
            }
        };

        let canon_root = if let Some(cached) = self.canonical_root.get() {
            cached.as_path()
        } else {
            let Ok(resolved) = tokio::fs::canonicalize(&self.root).await else {
                return if fallthrough_on_miss {
                    None
                } else {
                    Some(static_error(StatusCode::NOT_FOUND, head_only))
                };
            };
            let _ = self.canonical_root.set(resolved);
            let Some(cached) = self.canonical_root.get() else {
                return if fallthrough_on_miss {
                    None
                } else {
                    Some(static_error(StatusCode::NOT_FOUND, head_only))
                };
            };
            cached.as_path()
        };

        serve_from_canonical_root(
            canon_root,
            &rel,
            head_only,
            req_headers,
            fallthrough_on_miss,
        )
        .await
    }
}

enum StaticRequest<'a> {
    Ready { rel: Cow<'a, str>, head_only: bool },
    Respond(Response<SsrStreamBody>),
}

fn prepare_static_request<'a>(
    prefix: &str,
    method: &Method,
    req_path: &'a str,
) -> Option<StaticRequest<'a>> {
    let head_only = match *method {
        Method::GET => false,
        Method::HEAD => true,
        _ => return None,
    };
    let raw_rel = strip_prefix_path(prefix, req_path)?;
    if raw_rel.is_empty() || raw_rel.starts_with('/') {
        return Some(StaticRequest::Respond(static_error(
            StatusCode::NOT_FOUND,
            head_only,
        )));
    }

    if !raw_rel.contains('%') {
        for raw_seg in raw_rel.split('/') {
            if raw_seg.is_empty()
                || (raw_seg.starts_with('.') && raw_seg != ".well-known")
                || raw_seg.contains('\\')
                || raw_seg.contains('\0')
            {
                return Some(StaticRequest::Respond(static_error(
                    StatusCode::NOT_FOUND,
                    head_only,
                )));
            }
        }
        return Some(StaticRequest::Ready {
            rel: Cow::Borrowed(raw_rel),
            head_only,
        });
    }

    let mut decoded_segments = Vec::new();
    for raw_seg in raw_rel.split('/') {
        let decoded = percent_decode_segment(raw_seg);
        if decoded.is_empty()
            || (decoded.starts_with('.') && decoded != ".well-known")
            || decoded.contains('/')
            || decoded.contains('\\')
            || decoded.contains('\0')
        {
            return Some(StaticRequest::Respond(static_error(
                StatusCode::NOT_FOUND,
                head_only,
            )));
        }
        decoded_segments.push(decoded);
    }

    Some(StaticRequest::Ready {
        rel: Cow::Owned(decoded_segments.join("/")),
        head_only,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRangeParse {
    None,
    Valid { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_byte_range(headers: &HeaderMap, total_len: u64) -> ByteRangeParse {
    let Some(raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return ByteRangeParse::None;
    };
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return ByteRangeParse::None;
    };
    if spec.contains(',') {
        return ByteRangeParse::None;
    }
    if total_len == 0 {
        return ByteRangeParse::Unsatisfiable;
    }
    let Some((start_str, end_str)) = spec.trim().split_once('-') else {
        return ByteRangeParse::Unsatisfiable;
    };
    let start_str = start_str.trim();
    let end_str = end_str.trim();

    if start_str.is_empty() {
        let Ok(suffix_len) = end_str.parse::<u64>() else {
            return ByteRangeParse::Unsatisfiable;
        };
        if suffix_len == 0 {
            return ByteRangeParse::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix_len);
        return ByteRangeParse::Valid {
            start,
            end: total_len - 1,
        };
    }

    let Ok(start) = start_str.parse::<u64>() else {
        return ByteRangeParse::Unsatisfiable;
    };
    if start >= total_len {
        return ByteRangeParse::Unsatisfiable;
    }

    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        let Ok(parsed_end) = end_str.parse::<u64>() else {
            return ByteRangeParse::Unsatisfiable;
        };
        if parsed_end < start {
            return ByteRangeParse::Unsatisfiable;
        }
        parsed_end.min(total_len - 1)
    };

    ByteRangeParse::Valid { start, end }
}

async fn resolve_dir_variant(
    canon_root: &Path,
    orig_path: &Path,
    rel: &str,
    req_headers: &HeaderMap,
) -> Option<(PathBuf, fs::Metadata, Option<ContentEncoding>)> {
    let compressible = is_compressible_path(orig_path);
    let encodings = if compressible {
        preferred_encodings(req_headers)
    } else {
        Vec::new()
    };
    let canon_root = canon_root.to_path_buf();
    let rel = rel.to_owned();

    tokio::task::spawn_blocking(move || {
        for encoding in encodings {
            let sidecar_rel = format!("{rel}{}", encoding.suffix());
            if let Ok(canon_sidecar) = fs::canonicalize(canon_root.join(&sidecar_rel))
                && canon_sidecar.starts_with(&canon_root)
                && let Ok(meta) = fs::metadata(&canon_sidecar)
                && meta.is_file()
            {
                return Some((canon_sidecar, meta, Some(encoding)));
            }
        }

        let canon_file = fs::canonicalize(canon_root.join(&rel)).ok()?;
        if !canon_file.starts_with(&canon_root) {
            return None;
        }
        let meta = fs::metadata(&canon_file).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some((canon_file, meta, None))
    })
    .await
    .ok()?
}

async fn serve_from_canonical_root(
    canon_root: &Path,
    rel: &str,
    head_only: bool,
    req_headers: &HeaderMap,
    fallthrough_on_miss: bool,
) -> Option<Response<SsrStreamBody>> {
    let orig_path = Path::new(rel);
    let Some((serve_path, meta, encoding)) =
        resolve_dir_variant(canon_root, orig_path, rel, req_headers).await
    else {
        return if fallthrough_on_miss {
            None
        } else {
            Some(static_error(StatusCode::NOT_FOUND, head_only))
        };
    };

    let hashed = !fallthrough_on_miss
        && orig_path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(is_hashed_asset);
    let etag = if hashed {
        None
    } else {
        Some(dir_weak_etag(&meta, encoding))
    };
    let compressible = is_compressible_path(orig_path);

    if let Some(ref tag) = etag
        && matches_if_none_match(req_headers, tag)
    {
        return Some(build_not_modified_response(
            orig_path,
            tag,
            encoding,
            compressible,
            hashed,
        ));
    }

    let total_len = meta.len();
    let range = parse_byte_range(req_headers, total_len);
    if range == ByteRangeParse::Unsatisfiable {
        return Some(build_range_not_satisfiable(total_len, head_only));
    }

    if let ByteRangeParse::Valid { start, end } = range {
        let range_len = end - start + 1;
        let body = if head_only {
            SsrStreamBody::empty()
        } else {
            let Ok(mut file) = tokio::fs::File::open(&serve_path).await else {
                return Some(static_error(StatusCode::NOT_FOUND, false));
            };
            if file.seek(SeekFrom::Start(start)).await.is_err() {
                return Some(static_error(StatusCode::INTERNAL_SERVER_ERROR, false));
            }
            if range_len <= STREAM_THRESHOLD_BYTES {
                let mut buf = vec![0u8; usize::try_from(range_len).unwrap_or(0)];
                if file.read_exact(&mut buf).await.is_err() {
                    return Some(static_error(StatusCode::INTERNAL_SERVER_ERROR, false));
                }
                SsrStreamBody::from_bytes(buf)
            } else {
                stream_file_range(file, range_len)
            }
        };
        return Some(build_file_response(
            orig_path,
            Some((start, end)),
            total_len,
            body,
            encoding,
            compressible,
            hashed,
            etag.as_deref(),
        ));
    }

    if head_only {
        return Some(build_file_response(
            orig_path,
            None,
            total_len,
            SsrStreamBody::empty(),
            encoding,
            compressible,
            hashed,
            etag.as_deref(),
        ));
    }

    if total_len > STREAM_THRESHOLD_BYTES {
        let Ok(file) = tokio::fs::File::open(&serve_path).await else {
            return Some(static_error(StatusCode::NOT_FOUND, false));
        };
        let body = stream_file_range(file, total_len);
        return Some(build_file_response(
            orig_path,
            None,
            total_len,
            body,
            encoding,
            compressible,
            hashed,
            etag.as_deref(),
        ));
    }

    let Ok(bytes) = tokio::fs::read(&serve_path).await else {
        return Some(static_error(StatusCode::NOT_FOUND, false));
    };
    let len = bytes.len() as u64;
    Some(build_file_response(
        orig_path,
        None,
        len,
        SsrStreamBody::from_bytes(bytes),
        encoding,
        compressible,
        hashed,
        etag.as_deref(),
    ))
}

fn stream_file_range(mut file: tokio::fs::File, mut remaining: u64) -> SsrStreamBody {
    let (tx, body) = SsrStreamBody::channel(8);
    tokio::spawn(async move {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        while remaining > 0 {
            let to_read = usize::try_from(remaining.min(STREAM_CHUNK_BYTES as u64))
                .unwrap_or(STREAM_CHUNK_BYTES);
            match file.read(&mut buf[..to_read]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    remaining = remaining.saturating_sub(n as u64);
                    if tx.send(Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    body
}

pub async fn serve_dir_for_method_async(
    prefix: &str,
    root: &Path,
    method: &Method,
    req_path: &str,
) -> Option<Response<SsrStreamBody>> {
    let empty = HeaderMap::new();
    serve_dir_for_method_with_headers_async(prefix, root, method, req_path, &empty).await
}

pub async fn serve_dir_for_method_with_headers_async(
    prefix: &str,
    root: &Path,
    method: &Method,
    req_path: &str,
    req_headers: &HeaderMap,
) -> Option<Response<SsrStreamBody>> {
    let (rel, head_only) = match prepare_static_request(prefix, method, req_path)? {
        StaticRequest::Ready { rel, head_only } => (rel, head_only),
        StaticRequest::Respond(resp) => return Some(resp),
    };

    let Ok(canon_root) = tokio::fs::canonicalize(root).await else {
        return Some(static_error(StatusCode::NOT_FOUND, head_only));
    };
    serve_from_canonical_root(&canon_root, &rel, head_only, req_headers, false).await
}

pub fn serve_embedded(
    prefix: &str,
    files: &'static [(&'static str, &'static [u8])],
    req_path: &str,
) -> Option<Response<SsrStreamBody>> {
    serve_embedded_for_method(prefix, files, &Method::GET, req_path)
}

pub fn serve_embedded_for_method(
    prefix: &str,
    files: &'static [(&'static str, &'static [u8])],
    method: &Method,
    req_path: &str,
) -> Option<Response<SsrStreamBody>> {
    let empty = HeaderMap::new();
    serve_embedded_with_headers(prefix, files, method, req_path, &empty)
}

pub fn serve_embedded_with_headers(
    prefix: &str,
    files: &'static [(&'static str, &'static [u8])],
    method: &Method,
    req_path: &str,
    req_headers: &HeaderMap,
) -> Option<Response<SsrStreamBody>> {
    serve_embedded_inner(prefix, files, method, req_path, req_headers, false)
}

pub fn serve_embedded_root_with_headers(
    files: &'static [(&'static str, &'static [u8])],
    method: &Method,
    req_path: &str,
    req_headers: &HeaderMap,
) -> Option<Response<SsrStreamBody>> {
    serve_embedded_inner("/", files, method, req_path, req_headers, true)
}

fn serve_embedded_inner(
    prefix: &str,
    files: &'static [(&'static str, &'static [u8])],
    method: &Method,
    req_path: &str,
    req_headers: &HeaderMap,
    fallthrough_on_miss: bool,
) -> Option<Response<SsrStreamBody>> {
    let (rel, head_only) = match prepare_static_request(prefix, method, req_path)? {
        StaticRequest::Ready { rel, head_only } => (rel, head_only),
        StaticRequest::Respond(resp) => {
            return if fallthrough_on_miss {
                None
            } else {
                Some(resp)
            };
        }
    };

    let orig_path = Path::new(rel.as_ref());
    let compressible = is_compressible_path(orig_path);
    let mut selected: Option<(usize, &'static [u8], Option<ContentEncoding>)> = None;

    if compressible {
        for encoding in preferred_encodings(req_headers) {
            let sidecar = format!("{rel}{}", encoding.suffix());
            if let Ok(idx) = files.binary_search_by_key(&sidecar.as_str(), |(path, _)| *path) {
                selected = Some((idx, files[idx].1, Some(encoding)));
                break;
            }
        }
    }

    if selected.is_none()
        && let Ok(idx) = files.binary_search_by_key(&rel.as_ref(), |(path, _)| *path)
    {
        selected = Some((idx, files[idx].1, None));
    }

    let Some((idx, data, encoding)) = selected else {
        return if fallthrough_on_miss {
            None
        } else {
            Some(static_error(StatusCode::NOT_FOUND, head_only))
        };
    };

    let hashed = !fallthrough_on_miss
        && orig_path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(is_hashed_asset);
    let cached_table = (!hashed).then(|| embedded_etag_table(files));
    let fallback_etag;
    let etag: Option<&str> = if hashed {
        None
    } else if strip_encoding_suffix(files[idx].0).1 == encoding
        && let Some(tag) = cached_table.as_deref().and_then(|t| t[idx].as_deref())
    {
        Some(tag)
    } else {
        fallback_etag = bytes_weak_etag(data, encoding);
        Some(&fallback_etag)
    };

    if let Some(tag) = etag
        && matches_if_none_match(req_headers, tag)
    {
        return Some(build_not_modified_response(
            orig_path,
            tag,
            encoding,
            compressible,
            hashed,
        ));
    }

    let total_len = data.len() as u64;
    let range = parse_byte_range(req_headers, total_len);
    if range == ByteRangeParse::Unsatisfiable {
        return Some(build_range_not_satisfiable(total_len, head_only));
    }
    if let ByteRangeParse::Valid { start, end } = range {
        let slice = &data[usize::try_from(start).unwrap_or(0)..=usize::try_from(end).unwrap_or(0)];
        let body = if head_only {
            SsrStreamBody::empty()
        } else {
            SsrStreamBody::from_bytes(Bytes::from_static(slice))
        };
        return Some(build_file_response(
            orig_path,
            Some((start, end)),
            total_len,
            body,
            encoding,
            compressible,
            hashed,
            etag,
        ));
    }

    let body = if head_only {
        SsrStreamBody::empty()
    } else {
        SsrStreamBody::from_bytes(Bytes::from_static(data))
    };
    Some(build_file_response(
        orig_path,
        None,
        total_len,
        body,
        encoding,
        compressible,
        hashed,
        etag,
    ))
}

type EtagTable = Arc<[Option<String>]>;
type EtagCache = HashMap<(usize, usize), EtagTable>;

fn strip_encoding_suffix(path: &str) -> (&str, Option<ContentEncoding>) {
    if let Some(base) = path.strip_suffix(".br") {
        (base, Some(ContentEncoding::Br))
    } else if let Some(base) = path.strip_suffix(".zst") {
        (base, Some(ContentEncoding::Zstd))
    } else if let Some(base) = path.strip_suffix(".gz") {
        (base, Some(ContentEncoding::Gzip))
    } else {
        (path, None)
    }
}

fn embedded_etag_table(files: &'static [(&'static str, &'static [u8])]) -> EtagTable {
    static CACHE: OnceLock<RwLock<EtagCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let key = (files.as_ptr() as usize, files.len());
    if let Ok(guard) = cache.read()
        && let Some(table) = guard.get(&key)
    {
        return Arc::clone(table);
    }
    let table: EtagTable = files
        .iter()
        .map(|(path, data)| {
            let (logical_path, encoding) = strip_encoding_suffix(path);
            let hashed = Path::new(logical_path)
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(is_hashed_asset);
            if hashed {
                None
            } else {
                Some(bytes_weak_etag(data, encoding))
            }
        })
        .collect::<Vec<_>>()
        .into();
    if let Ok(mut guard) = cache.write() {
        return Arc::clone(guard.entry(key).or_insert_with(|| Arc::clone(&table)));
    }
    table
}

fn is_prefetch_sw(file_name: Option<&str>) -> bool {
    file_name.is_some_and(|n| {
        n == "prefetch-sw.js"
            || (n.starts_with("prefetch-sw.")
                && Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("js")))
    })
}

fn build_not_modified_response(
    path: &Path,
    etag: &str,
    encoding: Option<ContentEncoding>,
    compressible: bool,
    hashed: bool,
) -> Response<SsrStreamBody> {
    let file_name = path.file_name().and_then(OsStr::to_str);
    let cache_control = if hashed {
        CACHE_IMMUTABLE
    } else {
        CACHE_NO_CACHE
    };

    let mut builder = Response::builder()
        .status(StatusCode::NOT_MODIFIED)
        .header(header::CACHE_CONTROL, cache_control);

    if let Ok(tag_val) = HeaderValue::from_str(etag) {
        builder = builder.header(header::ETAG, tag_val);
    }
    if let Some(enc) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, enc.header_value());
    }
    if compressible || encoding.is_some() {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if is_prefetch_sw(file_name) {
        builder = builder.header("service-worker-allowed", "/");
    }

    builder
        .body(SsrStreamBody::empty())
        .expect("valid HTTP 304 response")
}

fn build_range_not_satisfiable(total_len: u64, head_only: bool) -> Response<SsrStreamBody> {
    let content_range = format!("bytes */{total_len}");
    let body = if head_only {
        SsrStreamBody::empty()
    } else {
        SsrStreamBody::from_bytes("Range Not Satisfiable")
    };
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header(header::CONTENT_RANGE, content_range)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .expect("valid HTTP 416 response")
}

#[allow(clippy::too_many_arguments)]
fn build_file_response(
    path: &Path,
    range: Option<(u64, u64)>,
    total_len: u64,
    body: SsrStreamBody,
    encoding: Option<ContentEncoding>,
    compressible: bool,
    hashed: bool,
    etag: Option<&str>,
) -> Response<SsrStreamBody> {
    let content_type = content_type_for_path(path);
    let file_name = path.file_name().and_then(OsStr::to_str);
    let cache_control = if hashed {
        CACHE_IMMUTABLE
    } else {
        CACHE_NO_CACHE
    };

    let (status, content_length) = match range {
        Some((start, end)) => (StatusCode::PARTIAL_CONTENT, end - start + 1),
        None => (StatusCode::OK, total_len),
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, content_length)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, cache_control);

    if let Some((start, end)) = range {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total_len}"),
        );
    }
    if let Some(enc) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, enc.header_value());
    }
    if compressible || encoding.is_some() {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if let Some(tag) = etag
        && let Ok(tag_val) = HeaderValue::from_str(tag)
    {
        builder = builder.header(header::ETAG, tag_val);
    }
    if is_prefetch_sw(file_name) {
        builder = builder.header("service-worker-allowed", "/");
    }

    builder
        .body(body)
        .expect("valid HTTP static asset response")
}

fn static_error(status: StatusCode, head_only: bool) -> Response<SsrStreamBody> {
    let resp = status_response(status);
    if head_only {
        resp.map(|_| SsrStreamBody::empty())
    } else {
        resp
    }
}

fn strip_prefix_path<'a>(prefix: &str, req_path: &'a str) -> Option<&'a str> {
    if prefix.is_empty() {
        return None;
    }
    if prefix.ends_with('/') {
        req_path.strip_prefix(prefix)
    } else {
        req_path.strip_prefix(prefix)?.strip_prefix('/')
    }
}

fn is_compressible_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    ext.eq_ignore_ascii_case("js")
        || ext.eq_ignore_ascii_case("mjs")
        || ext.eq_ignore_ascii_case("css")
        || ext.eq_ignore_ascii_case("html")
        || ext.eq_ignore_ascii_case("htm")
        || ext.eq_ignore_ascii_case("json")
        || ext.eq_ignore_ascii_case("svg")
        || ext.eq_ignore_ascii_case("txt")
        || ext.eq_ignore_ascii_case("xml")
        || ext.eq_ignore_ascii_case("webmanifest")
        || ext.eq_ignore_ascii_case("wasm")
}

fn dir_weak_etag(meta: &fs::Metadata, encoding: Option<ContentEncoding>) -> String {
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
    let enc_tag = encoding.map_or("r", ContentEncoding::header_value);
    format!("W/\"{:x}-{secs:x}-{nanos:x}-{enc_tag}\"", meta.len())
}

pub(crate) fn bytes_weak_etag(data: &[u8], encoding: Option<ContentEncoding>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let enc_tag = encoding.map_or("r", ContentEncoding::header_value);
    format!("W/\"{:x}-{hash:016x}-{enc_tag}\"", data.len())
}

pub(crate) fn matches_if_none_match(headers: &HeaderMap, current_etag: &str) -> bool {
    let current_norm = strip_weak_prefix(current_etag);
    for val in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for item in raw.split(',') {
            let candidate = item.trim();
            if candidate == "*" || strip_weak_prefix(candidate) == current_norm {
                return true;
            }
        }
    }
    false
}

fn strip_weak_prefix(tag: &str) -> &str {
    tag.strip_prefix("W/")
        .or_else(|| tag.strip_prefix("w/"))
        .unwrap_or(tag)
}

fn is_hash_segment(seg: &str, allow_base64url: bool) -> bool {
    if seg.len() < 8 {
        return false;
    }
    if seg.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }
    if allow_base64url
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        let has_digit = seg.bytes().any(|b| b.is_ascii_digit());
        let has_upper = seg.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
        return (has_upper && has_lower) || (has_digit && (has_upper || has_lower));
    }
    false
}

fn is_hashed_asset(file_name: &str) -> bool {
    if file_name == "prefetch-sw.js" || file_name == "asset-manifest.json" {
        return false;
    }
    if file_name.starts_with("chunk-") {
        return true;
    }
    let mut parts = file_name.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() {
        return false;
    }
    let Some(mut prev) = parts.next() else {
        return false;
    };
    for next in parts {
        if !next.is_empty() && is_hash_segment(prev, true) {
            return true;
        }
        prev = next;
    }

    if let Some((stem, ext)) = file_name.rsplit_once('.')
        && !ext.is_empty()
        && let Some((prefix, suffix)) = stem.rsplit_once(['_', '-'])
        && !prefix.is_empty()
        && is_hash_segment(suffix, false)
    {
        return true;
    }

    false
}

fn content_type_for_path(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(OsStr::to_str) else {
        return "application/octet-stream";
    };
    if ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs") {
        "text/javascript; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("css") {
        "text/css; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") {
        "text/html; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("txt") {
        "text/plain; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("map") {
        "application/json; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("webmanifest") {
        "application/manifest+json; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("xml") {
        "application/xml; charset=utf-8"
    } else if ext.eq_ignore_ascii_case("svg") {
        "image/svg+xml"
    } else if ext.eq_ignore_ascii_case("wasm") {
        "application/wasm"
    } else if ext.eq_ignore_ascii_case("png") {
        "image/png"
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        "image/jpeg"
    } else if ext.eq_ignore_ascii_case("webp") {
        "image/webp"
    } else if ext.eq_ignore_ascii_case("avif") {
        "image/avif"
    } else if ext.eq_ignore_ascii_case("gif") {
        "image/gif"
    } else if ext.eq_ignore_ascii_case("woff2") {
        "font/woff2"
    } else if ext.eq_ignore_ascii_case("woff") {
        "font/woff"
    } else if ext.eq_ignore_ascii_case("ttf") {
        "font/ttf"
    } else if ext.eq_ignore_ascii_case("otf") {
        "font/otf"
    } else if ext.eq_ignore_ascii_case("ico") {
        "image/x-icon"
    } else if ext.eq_ignore_ascii_case("mp4") {
        "video/mp4"
    } else if ext.eq_ignore_ascii_case("webm") {
        "video/webm"
    } else if ext.eq_ignore_ascii_case("pdf") {
        "application/pdf"
    } else {
        "application/octet-stream"
    }
}
