use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy)]
pub struct NetworkProfile {
    pub name: &'static str,
    pub rtt_ms: u64,
    pub down_kbps: u64,
    pub up_kbps: u64,
}

impl NetworkProfile {
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "fast" => Ok(Self {
                name: "fast",
                rtt_ms: 0,
                down_kbps: 0,
                up_kbps: 0,
            }),
            "fast-4g" => Ok(Self {
                name: "fast-4g",
                rtt_ms: 40,
                down_kbps: 9_000,
                up_kbps: 1_500,
            }),
            "slow-3g" => Ok(Self {
                name: "slow-3g",
                rtt_ms: 300,
                down_kbps: 400,
                up_kbps: 400,
            }),
            "high-rtt" => Ok(Self {
                name: "high-rtt",
                rtt_ms: 250,
                down_kbps: 10_000,
                up_kbps: 5_000,
            }),
            other => Err(format!(
                "unknown --network profile {other:?} (expected fast, fast-4g, slow-3g, or high-rtt)"
            )),
        }
    }

    #[must_use]
    pub fn with_overrides(
        mut self,
        rtt_ms: Option<u64>,
        down_kbps: Option<u64>,
        up_kbps: Option<u64>,
    ) -> Self {
        if let Some(v) = rtt_ms {
            self.rtt_ms = v;
        }
        if let Some(v) = down_kbps {
            self.down_kbps = v;
        }
        if let Some(v) = up_kbps {
            self.up_kbps = v;
        }
        self
    }
}

#[derive(Debug, Clone)]
pub struct ProxyChunkLog {
    pub index: usize,
    pub ts_ms: f64,
    pub wire_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ProxyRequestLog {
    pub method: String,
    pub url: String,
    pub path: String,
    pub start_ms: f64,
    pub ttfb_ms: Option<f64>,
    pub end_ms: f64,
    pub status: Option<u16>,
    pub content_encoding: Option<String>,
    pub cache_control: Option<String>,
    pub content_type: Option<String>,
    pub is_kelva_stream: bool,
    pub request_bytes: u64,
    pub wire_bytes: u64,
    pub chunks: Vec<ProxyChunkLog>,
}

#[derive(Debug)]
struct ProxyShared {
    profile: NetworkProfile,
    epoch: Instant,
    logs: Mutex<Vec<ProxyRequestLog>>,
    origin_hits: Mutex<BTreeMap<String, u32>>,
    down_bucket: tokio::sync::Mutex<TokenBucket>,
    up_bucket: tokio::sync::Mutex<TokenBucket>,
}

#[derive(Debug)]
struct TokenBucket {
    bytes_per_sec: f64,
    tokens: f64,
    capacity: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(kbps: u64) -> Self {
        let bytes_per_sec = (kbps as f64) * 1000.0 / 8.0;
        let capacity = (bytes_per_sec * 0.1).max(4096.0);
        Self {
            bytes_per_sec,
            tokens: capacity,
            capacity,
            last_refill: Instant::now(),
        }
    }

    async fn consume(&mut self, bytes: usize) {
        if self.bytes_per_sec <= 0.0 || bytes == 0 {
            return;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.bytes_per_sec).min(self.capacity);
        self.last_refill = now;

        let needed = bytes as f64;
        if self.tokens >= needed {
            self.tokens -= needed;
            return;
        }

        let deficit = needed - self.tokens;
        self.tokens = 0.0;
        let wait_secs = deficit / self.bytes_per_sec;
        if wait_secs > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
            self.last_refill = Instant::now();
        }
    }
}

#[derive(Debug)]
pub struct ShaperProxy {
    addr: SocketAddr,
    shared: Arc<ProxyShared>,
    shutdown_tx: watch::Sender<bool>,
}

impl ShaperProxy {
    pub async fn start(profile: NetworkProfile, epoch: Instant) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let shared = Arc::new(ProxyShared {
            profile,
            epoch,
            logs: Mutex::new(Vec::new()),
            origin_hits: Mutex::new(BTreeMap::new()),
            down_bucket: tokio::sync::Mutex::new(TokenBucket::new(profile.down_kbps)),
            up_bucket: tokio::sync::Mutex::new(TokenBucket::new(profile.up_kbps)),
        });

        let accept_shared = Arc::clone(&shared);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            continue;
                        };
                        let conn_shared = Arc::clone(&accept_shared);
                        tokio::spawn(async move {
                            let _ = Box::pin(handle_proxy_connection(stream, conn_shared)).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            shared,
            shutdown_tx,
        })
    }

    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn snapshot_logs(&self) -> Vec<ProxyRequestLog> {
        self.shared.logs.lock().map_or_default(|g| g.clone())
    }

    pub fn origin_hits(&self) -> BTreeMap<String, u32> {
        self.shared.origin_hits.lock().map_or_default(|g| g.clone())
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for ShaperProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn handle_proxy_connection(stream: TcpStream, shared: Arc<ProxyShared>) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream);

    loop {
        let mut request_line = String::new();
        let n = reader.read_line(&mut request_line).await?;
        if n == 0 {
            return Ok(());
        }
        let trimmed = request_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(method) = parts.next().map(str::to_owned) else {
            return Ok(());
        };
        let Some(target) = parts.next().map(str::to_owned) else {
            return Ok(());
        };
        let version = parts.next().unwrap_or("HTTP/1.1").to_owned();

        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let mut line = String::new();
            let read_n = reader.read_line(&mut line).await?;
            if read_n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
                headers.push((k.trim().to_owned(), v.trim().to_owned()));
            }
        }

        if method.eq_ignore_ascii_case("CONNECT") {
            let stream = reader.into_inner();
            return handle_connect_tunnel(stream, &target, shared).await;
        }

        let content_length = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        let is_chunked_req = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        });

        let mut req_body = Vec::new();
        if is_chunked_req {
            read_chunked_into(&mut reader, &mut req_body).await?;
        } else if content_length > 0 {
            req_body.resize(content_length, 0);
            reader.read_exact(&mut req_body).await?;
        }

        let Some((host_port, full_url, origin_path)) = parse_http_target(&target, &headers) else {
            let _ = reader
                .get_mut()
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Ok(());
        };

        let is_kelva_stream = headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-kelva-stream") && v.trim() == "1");

        let start_ms = elapsed_ms(shared.epoch);
        if shared.profile.rtt_ms > 0 {
            tokio::time::sleep(Duration::from_millis(shared.profile.rtt_ms / 2)).await;
        }
        pace_upstream(&shared, req_body.len()).await;

        let Ok(mut upstream) = TcpStream::connect(&host_port).await else {
            let _ = reader
                .get_mut()
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Ok(());
        };
        let _ = upstream.set_nodelay(true);

        if let Ok(mut hits) = shared.origin_hits.lock() {
            *hits.entry(full_url.clone()).or_insert(0) += 1;
        }

        let mut out_req = format!("{method} {origin_path} {version}\r\n");
        let mut has_host = false;
        for (k, v) in &headers {
            if k.eq_ignore_ascii_case("proxy-connection")
                || k.eq_ignore_ascii_case("connection")
                || k.eq_ignore_ascii_case("transfer-encoding")
                || k.eq_ignore_ascii_case("content-length")
            {
                continue;
            }
            if k.eq_ignore_ascii_case("host") {
                has_host = true;
            }
            out_req.push_str(k);
            out_req.push_str(": ");
            out_req.push_str(v);
            out_req.push_str("\r\n");
        }
        if !has_host {
            out_req.push_str("Host: ");
            out_req.push_str(&host_port);
            out_req.push_str("\r\n");
        }
        if !req_body.is_empty()
            || method.eq_ignore_ascii_case("POST")
            || method.eq_ignore_ascii_case("PUT")
            || method.eq_ignore_ascii_case("PATCH")
        {
            let _ = write!(out_req, "Content-Length: {}\r\n", req_body.len());
        }
        out_req.push_str("Connection: close\r\n\r\n");

        upstream.write_all(out_req.as_bytes()).await?;
        if !req_body.is_empty() {
            upstream.write_all(&req_body).await?;
        }
        upstream.flush().await?;

        let mut up_reader = BufReader::new(upstream);
        let mut status_line = String::new();
        let status_n = up_reader.read_line(&mut status_line).await?;
        if status_n == 0 {
            return Ok(());
        }
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok());

        let mut resp_headers = Vec::new();
        let mut raw_header_block = status_line.clone();
        loop {
            let mut line = String::new();
            let hn = up_reader.read_line(&mut line).await?;
            if hn == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
                let key = k.trim().to_owned();
                let val = v.trim().to_owned();
                if !key.eq_ignore_ascii_case("connection")
                    && !key.eq_ignore_ascii_case("keep-alive")
                {
                    raw_header_block.push_str(&line);
                }
                resp_headers.push((key, val));
            }
        }
        raw_header_block.push_str("Connection: close\r\n\r\n");

        let content_encoding = header_val(&resp_headers, "content-encoding");
        let cache_control = header_val(&resp_headers, "cache-control");
        let content_type = header_val(&resp_headers, "content-type");
        let resp_chunked = resp_headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        });
        let resp_content_len = resp_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<u64>().ok());

        if shared.profile.rtt_ms > 0 {
            let half = shared.profile.rtt_ms - (shared.profile.rtt_ms / 2);
            if half > 0 {
                tokio::time::sleep(Duration::from_millis(half)).await;
            }
        }
        let ttfb_ms = Some(elapsed_ms(shared.epoch));

        let client = reader.get_mut();
        client.write_all(raw_header_block.as_bytes()).await?;
        client.flush().await?;

        let mut wire_bytes = 0u64;
        let mut chunks = Vec::new();

        let no_body = method.eq_ignore_ascii_case("HEAD")
            || matches!(status_code, Some(100..=199 | 204 | 304));

        if !no_body {
            if resp_chunked {
                let mut chunk_idx = 0usize;
                loop {
                    let mut size_line = String::new();
                    let sn = up_reader.read_line(&mut size_line).await?;
                    if sn == 0 {
                        break;
                    }
                    let size_hex = size_line
                        .trim_end_matches(['\r', '\n'])
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim();
                    let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
                        break;
                    };
                    if chunk_len == 0 {
                        client.write_all(b"0\r\n\r\n").await?;
                        client.flush().await?;
                        // Consume trailing CRLF/trailers.
                        loop {
                            let mut trailer = String::new();
                            let tn = up_reader.read_line(&mut trailer).await?;
                            if tn == 0 || trailer == "\r\n" || trailer == "\n" {
                                break;
                            }
                        }
                        break;
                    }
                    let mut buf = vec![0u8; chunk_len];
                    up_reader.read_exact(&mut buf).await?;
                    let mut crlf = [0u8; 2];
                    let _ = up_reader.read_exact(&mut crlf).await;

                    pace_downstream(&shared, chunk_len).await;
                    let chunk_ts_ms = elapsed_ms(shared.epoch);
                    chunk_idx += 1;
                    wire_bytes = wire_bytes.saturating_add(chunk_len as u64);
                    chunks.push(ProxyChunkLog {
                        index: chunk_idx,
                        ts_ms: chunk_ts_ms,
                        wire_bytes: chunk_len as u64,
                    });

                    client
                        .write_all(format!("{chunk_len:x}\r\n").as_bytes())
                        .await?;
                    client.write_all(&buf).await?;
                    client.write_all(b"\r\n").await?;
                    client.flush().await?;
                }
            } else if let Some(mut remaining) = resp_content_len {
                let mut buf = [0u8; 16 * 1024];
                while remaining > 0 {
                    let to_read = (remaining as usize).min(buf.len());
                    let n = up_reader.read(&mut buf[..to_read]).await?;
                    if n == 0 {
                        break;
                    }
                    pace_downstream(&shared, n).await;
                    wire_bytes = wire_bytes.saturating_add(n as u64);
                    remaining -= n as u64;
                    client.write_all(&buf[..n]).await?;
                }
                client.flush().await?;
            } else {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    let n = up_reader.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    pace_downstream(&shared, n).await;
                    wire_bytes = wire_bytes.saturating_add(n as u64);
                    client.write_all(&buf[..n]).await?;
                }
                client.flush().await?;
            }
        }

        let end_ms = elapsed_ms(shared.epoch);
        if let Ok(mut logs) = shared.logs.lock() {
            logs.push(ProxyRequestLog {
                method,
                url: full_url,
                path: origin_path,
                start_ms,
                ttfb_ms,
                end_ms,
                status: status_code,
                content_encoding,
                cache_control,
                content_type,
                is_kelva_stream,
                request_bytes: req_body.len() as u64,
                wire_bytes,
                chunks,
            });
        }

        // We sent `Connection: close`, so end this proxy connection cleanly.
        return Ok(());
    }
}

async fn handle_connect_tunnel(
    mut client: TcpStream,
    authority: &str,
    shared: Arc<ProxyShared>,
) -> io::Result<()> {
    let target = authority_with_default_port(authority, 443);
    if shared.profile.rtt_ms > 0 {
        tokio::time::sleep(Duration::from_millis(shared.profile.rtt_ms)).await;
    }
    let Ok(upstream) = TcpStream::connect(&target).await else {
        let _ = client
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;

    let (mut cr, mut cw) = client.into_split();
    let (mut ur, mut uw) = upstream.into_split();

    let shared_up = Arc::clone(&shared);
    let c2u = tokio::spawn(async move {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = cr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            pace_upstream(&shared_up, n).await;
            if uw.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });

    let shared_down = Arc::clone(&shared);
    let u2c = tokio::spawn(async move {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = ur.read(&mut buf).await {
            if n == 0 {
                break;
            }
            pace_downstream(&shared_down, n).await;
            if cw.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });

    let _ = tokio::join!(c2u, u2c);
    Ok(())
}

async fn pace_downstream(shared: &ProxyShared, bytes: usize) {
    if shared.profile.down_kbps == 0 || bytes == 0 {
        return;
    }
    let mut bucket = shared.down_bucket.lock().await;
    bucket.consume(bytes).await;
}

async fn pace_upstream(shared: &ProxyShared, bytes: usize) {
    if shared.profile.up_kbps == 0 || bytes == 0 {
        return;
    }
    let mut bucket = shared.up_bucket.lock().await;
    bucket.consume(bytes).await;
}

async fn read_chunked_into<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let hex = line
            .trim_end_matches(['\r', '\n'])
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if len == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer).await;
            break;
        }
        let start = out.len();
        out.resize(start + len, 0);
        reader.read_exact(&mut out[start..]).await?;
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf).await;
    }
    Ok(())
}

fn parse_http_target(
    target: &str,
    headers: &[(String, String)],
) -> Option<(String, String, String)> {
    if let Some(rest) = target.strip_prefix("http://") {
        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        let host_port = authority_with_default_port(authority, 80);
        let full_url = format!("http://{authority}{path}");
        return Some((host_port, full_url, path.to_owned()));
    }

    let host = header_val(headers, "host")?;
    let host_port = authority_with_default_port(&host, 80);
    let path = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("/{target}")
    };
    let full_url = format!("http://{host}{path}");
    Some((host_port, full_url, path))
}

fn authority_has_port(authority: &str) -> bool {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket
            .split_once(']')
            .is_some_and(|(_, rest)| rest.starts_with(':'))
    } else {
        authority.contains(':')
    }
}

fn authority_with_default_port(authority: &str, default_port: u16) -> String {
    if authority_has_port(authority) {
        authority.to_owned()
    } else {
        format!("{authority}:{default_port}")
    }
}

fn header_val(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn elapsed_ms(epoch: Instant) -> f64 {
    epoch.elapsed().as_secs_f64() * 1000.0
}

/// Sends an out-of-band HTTP/1.1 request (used by `--do "http <METHOD> <url>"`).
pub async fn send_oob_http(method: &str, url: &str) -> Result<u16, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("out-of-band http step only supports http:// URLs, got {url:?}"))?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let host_port = authority_with_default_port(authority, 80);

    let mut stream = TcpStream::connect(&host_port)
        .await
        .map_err(|err| format!("failed to connect to {host_port}: {err}"))?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|err| format!("failed to send {method} {url}: {err}"))?;
    stream
        .flush()
        .await
        .map_err(|err| format!("failed to flush {method} {url}: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .await
        .map_err(|err| format!("failed to read response from {url}: {err}"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed HTTP status line from {url}: {status_line:?}"))?;
    Ok(status)
}
