use http::{HeaderMap, HeaderValue, header};
#[cfg(feature = "compression")]
use std::io::Write as _;

#[cfg(feature = "compression")]
use bytes::Bytes;
#[cfg(feature = "compression")]
use http::Response;
#[cfg(feature = "compression")]
use tokio::sync::mpsc;

#[cfg(feature = "compression")]
use crate::transport::body::{BodyKind, SsrStreamBody};

#[cfg(feature = "compression")]
pub(crate) const MIN_COMPRESS_BYTES: usize = 512;
#[cfg(feature = "compression")]
const OFFLOAD_COMPRESS_BYTES: usize = 32 * 1024;
#[cfg(feature = "compression")]
const STREAM_BROTLI_LGWIN: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    Br,
    Zstd,
    Gzip,
}

impl ContentEncoding {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Br => ".br",
            Self::Zstd => ".zst",
            Self::Gzip => ".gz",
        }
    }

    pub const fn header_value(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Zstd => "zstd",
            Self::Gzip => "gzip",
        }
    }

    const fn priority_rank(self) -> u8 {
        match self {
            Self::Br => 3,
            Self::Zstd => 2,
            Self::Gzip => 1,
        }
    }
}

pub fn preferred_encodings(headers: &HeaderMap) -> Vec<ContentEncoding> {
    let mut br_q: Option<f32> = None;
    let mut zstd_q: Option<f32> = None;
    let mut gzip_q: Option<f32> = None;
    let mut wildcard_q: Option<f32> = None;

    for val in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for item in raw.split(',') {
            let mut parts = item.split(';');
            let Some(token) = parts.next().map(str::trim) else {
                continue;
            };
            if token.is_empty() {
                continue;
            }
            let mut q = 1.0_f32;
            for param in parts {
                if let Some(q_str) = param.trim().strip_prefix("q=")
                    && let Ok(parsed) = q_str.trim().parse::<f32>()
                {
                    q = parsed.clamp(0.0, 1.0);
                }
            }
            if token.eq_ignore_ascii_case("br") {
                br_q = Some(q);
            } else if token.eq_ignore_ascii_case("zstd") {
                zstd_q = Some(q);
            } else if token.eq_ignore_ascii_case("gzip") {
                gzip_q = Some(q);
            } else if token == "*" {
                wildcard_q = Some(q);
            }
        }
    }

    let mut candidates = Vec::with_capacity(3);
    for (enc, explicit_q) in [
        (ContentEncoding::Br, br_q),
        (ContentEncoding::Zstd, zstd_q),
        (ContentEncoding::Gzip, gzip_q),
    ] {
        let q = explicit_q.or(wildcard_q).unwrap_or(0.0);
        if q > 0.0 {
            candidates.push((enc, q));
        }
    }

    candidates.sort_by(|(a_enc, a_q), (b_enc, b_q)| {
        b_q.total_cmp(a_q)
            .then_with(|| b_enc.priority_rank().cmp(&a_enc.priority_rank()))
    });
    candidates.into_iter().map(|(enc, _)| enc).collect()
}

pub fn ensure_vary_accept_encoding(headers: &mut HeaderMap) {
    let already_covered = headers.get_all(header::VARY).iter().any(|val| {
        val.to_str().is_ok_and(|raw| {
            raw.split(',').any(|part| {
                let trimmed = part.trim();
                trimmed == "*" || trimmed.eq_ignore_ascii_case("accept-encoding")
            })
        })
    });
    if !already_covered {
        headers.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
}

#[cfg(feature = "compression")]
pub(crate) fn is_compressible_content_type(headers: &HeaderMap) -> bool {
    let Some(ct) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let mime = ct.split(';').next().unwrap_or(ct).trim();
    mime.eq_ignore_ascii_case("text/html")
        || mime.eq_ignore_ascii_case("application/x-kelva-stream")
        || mime.eq_ignore_ascii_case("application/x-kelva-rpc")
        || mime.eq_ignore_ascii_case("text/plain")
        || mime.eq_ignore_ascii_case("application/json")
        || mime.eq_ignore_ascii_case("text/css")
        || mime.eq_ignore_ascii_case("text/javascript")
        || mime.eq_ignore_ascii_case("application/javascript")
        || mime.eq_ignore_ascii_case("image/svg+xml")
        || mime.eq_ignore_ascii_case("application/xml")
}

#[cfg(feature = "compression")]
pub async fn compress_response(
    resp: Response<SsrStreamBody>,
    req_headers: &HeaderMap,
) -> Response<SsrStreamBody> {
    let status = resp.status();
    if status.is_informational()
        || status == http::StatusCode::NO_CONTENT
        || status == http::StatusCode::NOT_MODIFIED
        || resp.headers().contains_key(header::CONTENT_ENCODING)
        || !is_compressible_content_type(resp.headers())
    {
        return resp;
    }

    let (mut parts, body) = resp.into_parts();
    ensure_vary_accept_encoding(&mut parts.headers);

    let Some(&encoding) = preferred_encodings(req_headers).first() else {
        return Response::from_parts(parts, body);
    };

    match body.into_kind() {
        BodyKind::Empty => Response::from_parts(parts, SsrStreamBody::empty()),
        BodyKind::Buffered(data) => {
            if data.len() < MIN_COMPRESS_BYTES {
                return Response::from_parts(parts, SsrStreamBody::from_bytes(data));
            }
            let compressed = if data.len() >= OFFLOAD_COMPRESS_BYTES {
                let data_clone = data.clone();
                tokio::task::spawn_blocking(move || {
                    compress_bytes_with_quality(encoding, &data_clone, false)
                })
                .await
                .ok()
                .flatten()
            } else {
                compress_bytes_with_quality(encoding, &data, false)
            };
            match compressed {
                Some(compressed) if compressed.len() < data.len() => {
                    parts.headers.insert(
                        header::CONTENT_ENCODING,
                        HeaderValue::from_static(encoding.header_value()),
                    );
                    if parts.headers.contains_key(header::CONTENT_LENGTH) {
                        parts
                            .headers
                            .insert(header::CONTENT_LENGTH, HeaderValue::from(compressed.len()));
                    }
                    Response::from_parts(parts, SsrStreamBody::from_bytes(compressed))
                }
                _ => Response::from_parts(parts, SsrStreamBody::from_bytes(data)),
            }
        }
        BodyKind::Stream(rx) => {
            parts.headers.insert(
                header::CONTENT_ENCODING,
                HeaderValue::from_static(encoding.header_value()),
            );
            parts.headers.remove(header::CONTENT_LENGTH);
            let compressed_body = spawn_stream_compressor(encoding, rx);
            Response::from_parts(parts, compressed_body)
        }
    }
}

#[cfg(feature = "compression")]
fn brotli_lgwin(len: usize) -> u32 {
    len.checked_next_power_of_two()
        .map_or(22, |n| n.trailing_zeros().clamp(10, 22))
}

#[cfg(feature = "compression")]
pub(crate) fn compress_bytes_with_quality(
    encoding: ContentEncoding,
    data: &[u8],
    high_ratio: bool,
) -> Option<Vec<u8>> {
    match encoding {
        ContentEncoding::Br => {
            let quality = if high_ratio { 9 } else { 4 };
            let lgwin = brotli_lgwin(data.len());
            let mut out = Vec::with_capacity(data.len() / 2);
            {
                let mut encoder = brotli::CompressorWriter::new(&mut out, 4096, quality, lgwin);
                encoder.write_all(data).ok()?;
                encoder.flush().ok()?;
            }
            Some(out)
        }
        ContentEncoding::Zstd => {
            let level = if high_ratio { 6 } else { 3 };
            zstd::bulk::compress(data, level).ok()
        }
        ContentEncoding::Gzip => {
            let level = if high_ratio {
                flate2::Compression::default()
            } else {
                flate2::Compression::fast()
            };
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::with_capacity(data.len() / 2), level);
            encoder.write_all(data).ok()?;
            encoder.finish().ok()
        }
    }
}

#[cfg(feature = "compression")]
struct SharedVecWriter {
    buf: Vec<u8>,
}

#[cfg(feature = "compression")]
impl SharedVecWriter {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    fn take_reusing_capacity(&mut self) -> Vec<u8> {
        std::mem::replace(&mut self.buf, Vec::with_capacity(4096))
    }

    fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

#[cfg(feature = "compression")]
impl std::io::Write for SharedVecWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "compression")]
async fn compress_stream_chunks<E: std::io::Write>(
    encoder: &mut E,
    mut take_buf: impl FnMut(&mut E) -> Vec<u8>,
    rx: &mut mpsc::Receiver<Bytes>,
    tx: &mpsc::Sender<Bytes>,
) -> bool {
    while let Some(chunk) = rx.recv().await {
        if chunk.is_empty() {
            continue;
        }
        if encoder.write_all(&chunk).is_err() || encoder.flush().is_err() {
            return false;
        }
        let out = take_buf(encoder);
        if !out.is_empty() && tx.send(Bytes::from(out)).await.is_err() {
            return false;
        }
    }
    true
}

#[cfg(feature = "compression")]
fn spawn_stream_compressor(
    encoding: ContentEncoding,
    mut rx: mpsc::Receiver<Bytes>,
) -> SsrStreamBody {
    let (tx, body) = SsrStreamBody::channel(16);
    tokio::spawn(async move {
        match encoding {
            ContentEncoding::Br => {
                let mut encoder = brotli::CompressorWriter::new(
                    SharedVecWriter::new(),
                    4096,
                    4,
                    STREAM_BROTLI_LGWIN,
                );
                if !compress_stream_chunks(
                    &mut encoder,
                    |enc| enc.get_mut().take_reusing_capacity(),
                    &mut rx,
                    &tx,
                )
                .await
                {
                    return;
                }
                let tail = encoder.into_inner().into_vec();
                if !tail.is_empty() {
                    let _ = tx.send(Bytes::from(tail)).await;
                }
            }
            ContentEncoding::Zstd => {
                let Ok(mut encoder) = zstd::stream::write::Encoder::new(SharedVecWriter::new(), 3)
                else {
                    return;
                };
                if !compress_stream_chunks(
                    &mut encoder,
                    |enc| enc.get_mut().take_reusing_capacity(),
                    &mut rx,
                    &tx,
                )
                .await
                {
                    return;
                }
                if let Ok(writer) = encoder.finish() {
                    let tail = writer.into_vec();
                    if !tail.is_empty() {
                        let _ = tx.send(Bytes::from(tail)).await;
                    }
                }
            }
            ContentEncoding::Gzip => {
                let mut encoder = flate2::write::GzEncoder::new(
                    SharedVecWriter::new(),
                    flate2::Compression::fast(),
                );
                if !compress_stream_chunks(
                    &mut encoder,
                    |enc| enc.get_mut().take_reusing_capacity(),
                    &mut rx,
                    &tx,
                )
                .await
                {
                    return;
                }
                if let Ok(writer) = encoder.finish() {
                    let tail = writer.into_vec();
                    if !tail.is_empty() {
                        let _ = tx.send(Bytes::from(tail)).await;
                    }
                }
            }
        }
    });
    body
}
