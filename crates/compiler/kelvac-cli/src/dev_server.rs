use std::convert::Infallible;
use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST, SET_COOKIE,
    TRANSFER_ENCODING, X_CONTENT_TYPE_OPTIONS,
};
use http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body::{Body, Frame};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use kelva_kbp::stream::{StreamChunkKind, write_chunk};
use kelvac_frontend::FrontendDiagnostic;
use kelvac_ir::dev_protocol::{DEV_PROTOCOL_VERSION, DevPropsPayload};
use kelvac_ir::wire::{
    ATTR_DELTA, CONTENT_TYPE_STREAM, HEADER_DEV_PROPS, HEADER_EVENTS, HEADER_HEAD, HEADER_LAYOUT,
    HEADER_LAYOUTS, HEADER_STREAM, HEADER_SWAP_DEPTH, HEADER_TITLE, KBP_SCRIPT_TYPE,
};
use kelvac_ir::write_escaped_html;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};

use crate::interp::{IrInterpreter, encode_b85};

const SSE_PING_INTERVAL: Duration = Duration::from_secs(15);
const BACKEND_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const DEV_CLIENT_TAG: &str = "<script type=\"module\" src=\"/_kv/dev-client.js\"></script>";
const DEV_CLIENT_JS: &str = include_str!("dev_client.js");
const BODY_CLOSE_TAG: &[u8] = b"</body>";

#[derive(Debug)]
pub(crate) struct DevState {
    interp: RwLock<Option<IrInterpreter>>,
    compiled_build_hash: AtomicU32,
    markup_dirty: AtomicBool,
    backend_ready: AtomicBool,
    server_id: u64,
    last_diagnostics: RwLock<Vec<FrontendDiagnostic>>,
    sse_tx: broadcast::Sender<Bytes>,
    backend_port: u16,
}

impl DevState {
    pub(crate) fn new(
        interp: Option<IrInterpreter>,
        compiled_build_hash: u32,
        initial_diagnostics: Vec<FrontendDiagnostic>,
        backend_port: u16,
    ) -> Self {
        let (sse_tx, _) = broadcast::channel(64);
        let server_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        Self {
            interp: RwLock::new(interp),
            compiled_build_hash: AtomicU32::new(compiled_build_hash),
            markup_dirty: AtomicBool::new(false),
            backend_ready: AtomicBool::new(false),
            server_id,
            last_diagnostics: RwLock::new(initial_diagnostics),
            sse_tx,
            backend_port,
        }
    }

    pub(crate) fn update_interpreter(&self, next: IrInterpreter) {
        if let Ok(mut guard) = self.interp.write() {
            *guard = Some(next);
        }
    }

    pub(crate) fn set_compiled_build_hash(&self, hash: u32) {
        self.compiled_build_hash.store(hash, Ordering::Release);
    }

    pub(crate) fn set_markup_dirty(&self, dirty: bool) {
        self.markup_dirty.store(dirty, Ordering::Release);
    }

    pub(crate) fn set_backend_ready(&self, ready: bool) {
        self.backend_ready.store(ready, Ordering::Release);
    }

    pub(crate) fn set_diagnostics(&self, diags: Vec<FrontendDiagnostic>) {
        if let Ok(mut guard) = self.last_diagnostics.write() {
            guard.clone_from(&diags);
        }
        let payload = DiagnosticEventPayload { diagnostics: diags };
        if let Ok(json) = serde_json::to_string(&payload) {
            self.broadcast_sse("diagnostic", &json);
        }
    }

    pub(crate) fn clear_diagnostics(&self) {
        if let Ok(mut guard) = self.last_diagnostics.write() {
            guard.clear();
        }
        self.broadcast_sse("clear-diagnostics", "{}");
    }

    pub(crate) fn broadcast_sse(&self, event: &str, data_json: &str) {
        let msg = Bytes::from(format_sse_event(event, data_json));
        let _ = self.sse_tx.send(msg);
    }
}

#[derive(Debug, Serialize)]
struct DiagnosticEventPayload {
    diagnostics: Vec<FrontendDiagnostic>,
}

pub(crate) struct DevServerHandle {
    shutdown_tx: watch::Sender<bool>,
}

impl DevServerHandle {
    pub(crate) fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for DevServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ChannelBody {
    rx: mpsc::Receiver<Bytes>,
}

impl ChannelBody {
    fn full(bytes: impl Into<Bytes>) -> Self {
        let (tx, rx) = mpsc::channel(1);
        let data = bytes.into();
        if !data.is_empty() {
            let _ = tx.try_send(data);
        }
        Self { rx }
    }

    fn channel(capacity: usize) -> (mpsc::Sender<Bytes>, Self) {
        let (tx, rx) = mpsc::channel(capacity);
        (tx, Self { rx })
    }
}

impl Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(Frame::data(bytes)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(crate) fn start_dev_server(
    host: &str,
    port: u16,
    state: Arc<DevState>,
) -> io::Result<(SocketAddr, DevServerHandle)> {
    let std_listener = std::net::TcpListener::bind((host, port))?;
    std_listener.set_nonblocking(true)?;
    let addr = std_listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    thread::Builder::new()
        .name("kelvac-dev-proxy".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let Ok(listener) = TcpListener::from_std(std_listener) else {
                    return;
                };
                loop {
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        accept_res = listener.accept() => {
                            let Ok((stream, _)) = accept_res else {
                                continue;
                            };
                            let _ = stream.set_nodelay(true);
                            let state_ref = Arc::clone(&state);
                            let conn_shutdown = shutdown_rx.clone();
                            tokio::spawn(async move {
                                let io = TokioIo::new(stream);
                                let svc = service_fn(move |req| {
                                    let st = Arc::clone(&state_ref);
                                    let sd = conn_shutdown.clone();
                                    async move { Ok::<_, Infallible>(handle_request(req, st, sd).await) }
                                });
                                let _ = server_http1::Builder::new()
                                    .keep_alive(false)
                                    .serve_connection(io, svc)
                                    .await;
                            });
                        }
                    }
                }
            });
        })?;

    Ok((addr, DevServerHandle { shutdown_tx }))
}

async fn handle_request(
    req: Request<Incoming>,
    state: Arc<DevState>,
    shutdown_rx: watch::Receiver<bool>,
) -> Response<ChannelBody> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    if method == Method::GET && path == "/_kv/dev/events" {
        return handle_sse(&state, shutdown_rx);
    }

    if (method == Method::GET || method == Method::HEAD) && path == "/_kv/dev-client.js" {
        let body = if method == Method::HEAD {
            ChannelBody::full(Bytes::new())
        } else {
            ChannelBody::full(Bytes::from_static(DEV_CLIENT_JS.as_bytes()))
        };
        let mut resp = Response::new(body);
        resp.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/javascript; charset=utf-8"),
        );
        resp.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if let Ok(len) = HeaderValue::from_str(&DEV_CLIENT_JS.len().to_string()) {
            resp.headers_mut().insert(CONTENT_LENGTH, len);
        }
        return resp;
    }

    if state.markup_dirty.load(Ordering::Acquire)
        && method == Method::GET
        && !path.starts_with("/_kv/")
        && let Some(resp) = try_render_via_interp(&req, &state).await
    {
        return resp;
    }

    proxy_to_backend(req, state).await
}

fn handle_sse(state: &DevState, mut shutdown_rx: watch::Receiver<bool>) -> Response<ChannelBody> {
    let (tx, body) = ChannelBody::channel(64);
    let mut rx = state.sse_tx.subscribe();
    let build_hash = state.compiled_build_hash.load(Ordering::Acquire);
    let server_id = state.server_id;
    let backend_ready = state.backend_ready.load(Ordering::Acquire);
    let initial_diags = state
        .last_diagnostics
        .read()
        .ok()
        .map_or_default(|g| g.clone());

    tokio::spawn(async move {
        let connected = format_sse_event(
            "connected",
            &format!(
                "{{\"build_hash\":{build_hash},\"server_id\":{server_id},\"backend_ready\":{backend_ready}}}"
            ),
        );
        if tx.send(Bytes::from(connected)).await.is_err() {
            return;
        }
        if !initial_diags.is_empty() {
            let payload = DiagnosticEventPayload {
                diagnostics: initial_diags,
            };
            if let Ok(json) = serde_json::to_string(&payload)
                && tx
                    .send(Bytes::from(format_sse_event("diagnostic", &json)))
                    .await
                    .is_err()
            {
                return;
            }
        }

        let mut ping = tokio::time::interval(SSE_PING_INTERVAL);
        ping.tick().await;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ping.tick() => {
                    if tx.send(Bytes::from_static(b": ping\n\n")).await.is_err() {
                        break;
                    }
                }
                msg = rx.recv() => {
                    match msg {
                        Ok(bytes) => {
                            if tx.send(bytes).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let mut resp = Response::new(body);
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn send_backend_request(
    backend_port: u16,
    req: Request<Bytes>,
) -> Option<Response<ChannelBody>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], backend_port));
    let mut stream = tokio::time::timeout(BACKEND_CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .ok()?
        .ok()?;
    let _ = stream.set_nodelay(true);

    let (parts, body_bytes) = req.into_parts();
    let is_head = parts.method == Method::HEAD;

    let mut head = Vec::with_capacity(512);
    let target = parts
        .uri
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    let _ = io::Write::write_fmt(
        &mut head,
        format_args!("{} {target} HTTP/1.1\r\n", parts.method.as_str()),
    );
    for (name, val) in &parts.headers {
        if *name == CONNECTION || *name == TRANSFER_ENCODING || *name == CONTENT_LENGTH {
            continue;
        }
        head.extend_from_slice(name.as_str().as_bytes());
        head.extend_from_slice(b": ");
        head.extend_from_slice(val.as_bytes());
        head.extend_from_slice(b"\r\n");
    }
    if !body_bytes.is_empty() || matches!(parts.method, Method::POST | Method::PUT | Method::PATCH)
    {
        let _ = io::Write::write_fmt(
            &mut head,
            format_args!("content-length: {}\r\n", body_bytes.len()),
        );
    }
    head.extend_from_slice(b"connection: close\r\n\r\n");

    stream.write_all(&head).await.ok()?;
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes).await.ok()?;
    }
    let _ = stream.flush().await;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).await.ok()?;
    if n == 0 {
        return None;
    }
    let status_code: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;
    let status = StatusCode::from_u16(status_code).ok()?;

    let mut resp_headers = http::HeaderMap::new();
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;

    loop {
        let mut line = String::new();
        let bytes_read = reader.read_line(&mut line).await.ok()?;
        if bytes_read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let Some((name_str, val_str)) = trimmed.split_once(':') else {
            continue;
        };
        let Ok(name) = HeaderName::from_bytes(name_str.trim().as_bytes()) else {
            continue;
        };
        let Ok(val) = HeaderValue::from_str(val_str.trim()) else {
            continue;
        };
        if name == TRANSFER_ENCODING
            && val
                .to_str()
                .is_ok_and(|s| s.to_ascii_lowercase().contains("chunked"))
        {
            is_chunked = true;
        } else if name == CONTENT_LENGTH {
            content_length = val.to_str().ok().and_then(|s| s.parse::<usize>().ok());
        }
        resp_headers.append(name, val);
    }

    let no_body = is_head
        || status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED;

    let body = if no_body {
        ChannelBody::full(Bytes::new())
    } else {
        let (tx, body) = ChannelBody::channel(16);
        tokio::spawn(async move {
            stream_backend_body(reader, is_chunked, content_length, tx).await;
        });
        body
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = resp_headers;
    Some(resp)
}

async fn stream_backend_body(
    mut reader: BufReader<TcpStream>,
    is_chunked: bool,
    content_length: Option<usize>,
    tx: mpsc::Sender<Bytes>,
) {
    if is_chunked {
        loop {
            let mut size_line = String::new();
            let Ok(n) = reader.read_line(&mut size_line).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
                break;
            };
            if chunk_len == 0 {
                break;
            }
            let mut remaining = chunk_len;
            while remaining > 0 {
                let to_read = remaining.min(16 * 1024);
                let mut buf = vec![0u8; to_read];
                if reader.read_exact(&mut buf).await.is_err() {
                    return;
                }
                remaining -= to_read;
                if tx.send(Bytes::from(buf)).await.is_err() {
                    return;
                }
            }
            let mut crlf = [0u8; 2];
            if reader.read_exact(&mut crlf).await.is_err() {
                break;
            }
        }
    } else if let Some(mut remaining) = content_length {
        while remaining > 0 {
            let to_read = remaining.min(16 * 1024);
            let mut buf = vec![0u8; to_read];
            let Ok(n) = reader.read(&mut buf).await else {
                break;
            };
            if n == 0 {
                break;
            }
            buf.truncate(n);
            remaining -= n;
            if tx.send(Bytes::from(buf)).await.is_err() {
                return;
            }
        }
    } else {
        loop {
            let mut buf = vec![0u8; 16 * 1024];
            let Ok(n) = reader.read(&mut buf).await else {
                break;
            };
            if n == 0 {
                break;
            }
            buf.truncate(n);
            if tx.send(Bytes::from(buf)).await.is_err() {
                return;
            }
        }
    }
}

async fn try_render_via_interp(
    req: &Request<Incoming>,
    state: &DevState,
) -> Option<Response<ChannelBody>> {
    let path = req.uri().path().to_owned();
    {
        let guard = state.interp.read().ok()?;
        let interp = guard.as_ref()?;
        if !interp.matches_route(&path) {
            return None;
        }
    }

    let target_uri: Uri = req
        .uri()
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str)
        .parse()
        .ok()?;

    let mut backend_req = Request::builder()
        .method(Method::GET)
        .uri(target_uri)
        .body(Bytes::new())
        .ok()?;

    copy_forward_headers(
        req.headers(),
        backend_req.headers_mut(),
        state.backend_port,
        true,
    );
    backend_req.headers_mut().insert(
        HeaderName::from_static(HEADER_DEV_PROPS),
        HeaderValue::from_static("1"),
    );

    let backend_resp = send_backend_request(state.backend_port, backend_req).await?;
    let is_json = backend_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"));
    if backend_resp.status() != StatusCode::OK || !is_json {
        return Some(forward_backend_response(backend_resp, false));
    }

    let set_cookies: Vec<HeaderValue> = backend_resp
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .cloned()
        .collect();

    let body_bytes = backend_resp.into_body().collect().await.ok()?.to_bytes();
    let payload: DevPropsPayload = match serde_json::from_slice(&body_bytes) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("warning: failed to parse dev-props payload for {path}: {err}");
            return None;
        }
    };

    if payload.protocol_version != DEV_PROTOCOL_VERSION {
        eprintln!(
            "warning: dev-props protocol mismatch for {path}: expected v{DEV_PROTOCOL_VERSION}, got v{}; falling back to backend",
            payload.protocol_version
        );
        return None;
    }

    let is_stream = req
        .headers()
        .get(HEADER_STREAM)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1");
    let effective_hash = if payload.build_hash != 0 {
        payload.build_hash
    } else {
        state.compiled_build_hash.load(Ordering::Acquire)
    };

    let layout_chain: Vec<&str> = payload.layout_header.as_deref().map_or_default(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|seg| !seg.is_empty())
            .collect()
    });
    let swap_depth = if is_stream {
        resolve_dev_swap_depth(req.headers(), &layout_chain)
    } else {
        0
    };
    let frame_id = u16::try_from(swap_depth).unwrap_or(0);
    let skip_layouts = if is_stream { swap_depth } else { 0 };
    let wrap_view_root = !is_stream || swap_depth < layout_chain.len();
    let page_only_events = is_stream && swap_depth >= layout_chain.len();

    let async_slots_opt =
        (!payload.async_slot_props.is_empty()).then_some(&payload.async_slot_props);
    let (render_result, events_csv) = {
        let guard = state.interp.read().ok()?;
        let interp = guard.as_ref()?;
        let render_for = |route: &str| {
            interp.render_route_at_depth_with_async(
                route,
                &payload.props,
                &payload.layout_props,
                async_slots_opt,
                skip_layouts,
                wrap_view_root,
                frame_id,
                effective_hash,
                payload.layout_header.as_deref(),
            )
        };
        let rendered = render_for(&path).or_else(|_| render_for(&payload.route_path));
        let evs = interp
            .route_events_csv_with_async(&path, page_only_events, async_slots_opt)
            .or_else(|| {
                interp.route_events_csv_with_async(
                    &payload.route_path,
                    page_only_events,
                    async_slots_opt,
                )
            });
        (rendered, evs)
    };

    let (rendered_html, kbp_frame, extra_frames) = match render_result {
        Ok(res) => res,
        Err(err) => {
            eprintln!("warning: dev IR interpreter failed for {path}: {err}");
            return None;
        }
    };

    let status = StatusCode::from_u16(payload.status).unwrap_or(StatusCode::OK);

    if is_stream {
        let mut stream_body = Vec::with_capacity(rendered_html.len() + kbp_frame.len() + 48);
        write_chunk(
            &mut stream_body,
            StreamChunkKind::HtmlShell,
            0,
            0,
            rendered_html.as_bytes(),
        );
        write_chunk(
            &mut stream_body,
            StreamChunkKind::KbpFrame,
            0,
            frame_id,
            &kbp_frame,
        );
        for (extra_fid, extra_kbp) in &extra_frames {
            write_chunk(
                &mut stream_body,
                StreamChunkKind::KbpFrame,
                0,
                *extra_fid,
                extra_kbp,
            );
        }
        write_chunk(&mut stream_body, StreamChunkKind::StreamEnd, 0, 0, &[]);

        let mut resp = Response::new(ChannelBody::full(stream_body));
        *resp.status_mut() = status;
        resp.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE_STREAM));
        resp.headers_mut().insert(
            HeaderName::from_static(HEADER_SWAP_DEPTH),
            HeaderValue::from(swap_depth),
        );
        if let Some(head_hv) = payload
            .head_header
            .as_deref()
            .and_then(|s| HeaderValue::from_str(s).ok())
            .or_else(|| build_dev_head_header(&payload.title))
        {
            resp.headers_mut()
                .insert(HeaderName::from_static(HEADER_HEAD), head_hv);
        }
        add_common_dev_headers(
            resp.headers_mut(),
            &payload,
            &set_cookies,
            true,
            events_csv.as_deref(),
        );
        return Some(resp);
    }

    let b85 = encode_b85(&kbp_frame);
    let mut doc = String::with_capacity(
        payload.head_html.len() + rendered_html.len() + b85.len() + DEV_CLIENT_TAG.len() + 128,
    );
    if payload.head_html.is_empty() {
        let mut escaped_title = Vec::with_capacity(payload.title.len());
        write_escaped_html(
            &mut escaped_title,
            if payload.title.is_empty() {
                "Kelva"
            } else {
                &payload.title
            },
        );
        doc.push_str(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>",
        );
        doc.push_str(&String::from_utf8_lossy(&escaped_title));
        doc.push_str("</title></head><body>");
    } else {
        doc.push_str(&payload.head_html);
    }
    doc.push_str(&rendered_html);
    doc.push_str("<script type=\"");
    doc.push_str(KBP_SCRIPT_TYPE);
    doc.push_str("\" ");
    doc.push_str(ATTR_DELTA);
    doc.push_str("=\"0\">");
    doc.push_str(&b85);
    doc.push_str("</script><!--/kv-->");
    for (extra_fid, extra_kbp) in &extra_frames {
        let extra_b85 = encode_b85(extra_kbp);
        doc.push_str("<script type=\"");
        doc.push_str(KBP_SCRIPT_TYPE);
        doc.push_str("\" ");
        doc.push_str(ATTR_DELTA);
        doc.push_str("=\"");
        doc.push_str(&extra_fid.to_string());
        doc.push_str("\">");
        doc.push_str(&extra_b85);
        doc.push_str("</script><!--/kv-->");
    }
    doc.push_str(DEV_CLIENT_TAG);
    doc.push_str("</body></html>");

    let mut resp = Response::new(ChannelBody::full(doc));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    add_common_dev_headers(
        resp.headers_mut(),
        &payload,
        &set_cookies,
        false,
        events_csv.as_deref(),
    );
    Some(resp)
}

fn add_common_dev_headers(
    headers: &mut http::HeaderMap,
    payload: &DevPropsPayload,
    set_cookies: &[HeaderValue],
    include_title: bool,
    events_csv: Option<&str>,
) {
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(
        HeaderName::from_static("x-kelva-dev-interp"),
        HeaderValue::from_static("1"),
    );
    if let Some(lh) = payload.layout_header.as_deref()
        && let Ok(hv) = HeaderValue::from_str(lh)
    {
        headers.insert(HeaderName::from_static(HEADER_LAYOUT), hv);
    }
    if include_title
        && !payload.title.is_empty()
        && let Ok(hv) = HeaderValue::from_str(&percent_encode_header(&payload.title))
    {
        headers.insert(HeaderName::from_static(HEADER_TITLE), hv);
    }
    if let Some(evs) = events_csv
        && !evs.is_empty()
        && let Ok(hv) = HeaderValue::from_str(evs)
    {
        headers.insert(HeaderName::from_static(HEADER_EVENTS), hv);
    }
    for cookie in set_cookies {
        headers.append(SET_COOKIE, cookie.clone());
    }
}

fn resolve_dev_swap_depth(headers: &http::HeaderMap, layout_chain: &[&str]) -> usize {
    let Some(raw) = headers.get(HEADER_LAYOUTS).and_then(|v| v.to_str().ok()) else {
        return layout_chain.len();
    };
    let incoming: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .collect();
    incoming
        .iter()
        .zip(layout_chain.iter())
        .take_while(|(a, b)| a == b)
        .count()
}

fn build_dev_head_header(title: &str) -> Option<HeaderValue> {
    if title.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(title.len() + 16);
    out.push_str("{\"title\":");
    write_ascii_json_str(&mut out, title);
    out.push('}');
    HeaderValue::from_str(&out).ok()
}

fn write_ascii_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7F => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn copy_forward_headers(
    src: &http::HeaderMap,
    dst: &mut http::HeaderMap,
    backend_port: u16,
    skip_dev_props: bool,
) {
    for (name, val) in src {
        if *name == CONNECTION
            || *name == ACCEPT_ENCODING
            || (skip_dev_props && name.as_str().eq_ignore_ascii_case(HEADER_DEV_PROPS))
        {
            continue;
        }
        dst.append(name.clone(), val.clone());
    }
    if !dst.contains_key(HOST)
        && let Ok(host) = HeaderValue::from_str(&format!("127.0.0.1:{backend_port}"))
    {
        dst.insert(HOST, host);
    }
    dst.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
}

async fn proxy_to_backend(req: Request<Incoming>, state: Arc<DevState>) -> Response<ChannelBody> {
    let method = req.method().clone();
    let is_head = method == Method::HEAD;
    let target_uri: Uri = req
        .uri()
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str)
        .parse()
        .unwrap_or_else(|_| Uri::from_static("/"));
    let orig_headers = req.headers().clone();

    let req_bytes = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => Bytes::new(),
    };

    let Ok(mut backend_req) = Request::builder()
        .method(method)
        .uri(target_uri)
        .body(req_bytes)
    else {
        return backend_unavailable_response(state.backend_port);
    };

    copy_forward_headers(
        &orig_headers,
        backend_req.headers_mut(),
        state.backend_port,
        false,
    );

    let Some(backend_resp) = send_backend_request(state.backend_port, backend_req).await else {
        return backend_unavailable_response(state.backend_port);
    };

    forward_backend_response(backend_resp, is_head)
}

fn forward_backend_response(
    backend_resp: Response<ChannelBody>,
    is_head: bool,
) -> Response<ChannelBody> {
    let status = backend_resp.status();
    let no_body = is_head
        || status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED;
    let is_html = !no_body
        && backend_resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));

    let mut resp_headers = http::HeaderMap::new();
    for (name, val) in backend_resp.headers() {
        if *name == CONNECTION || *name == TRANSFER_ENCODING {
            continue;
        }
        if is_html && *name == CONTENT_LENGTH {
            continue;
        }
        resp_headers.append(name.clone(), val.clone());
    }

    if no_body {
        let mut resp = Response::new(ChannelBody::full(Bytes::new()));
        *resp.status_mut() = status;
        *resp.headers_mut() = resp_headers;
        return resp;
    }

    let (out_tx, out_body) = ChannelBody::channel(16);
    let mut upstream_body = backend_resp.into_body();
    tokio::spawn(async move {
        if is_html {
            stream_html_with_dev_client(upstream_body, out_tx).await;
        } else {
            while let Some(Ok(frame)) = upstream_body.frame().await {
                if let Ok(data) = frame.into_data()
                    && !data.is_empty()
                    && out_tx.send(data).await.is_err()
                {
                    break;
                }
            }
        }
    });

    let mut resp = Response::new(out_body);
    *resp.status_mut() = status;
    *resp.headers_mut() = resp_headers;
    resp
}

async fn stream_html_with_dev_client(mut upstream: ChannelBody, out_tx: mpsc::Sender<Bytes>) {
    let mut tail: Vec<u8> = Vec::new();
    let mut injected = false;
    let keep_len = BODY_CLOSE_TAG.len().saturating_sub(1);

    while let Some(Ok(frame)) = upstream.frame().await {
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        if injected {
            if out_tx.send(data).await.is_err() {
                return;
            }
            continue;
        }

        tail.extend_from_slice(&data);
        if let Some(pos) = find_ascii_case_insensitive(&tail, BODY_CLOSE_TAG) {
            let mut out = Vec::with_capacity(tail.len() + DEV_CLIENT_TAG.len());
            out.extend_from_slice(&tail[..pos]);
            out.extend_from_slice(DEV_CLIENT_TAG.as_bytes());
            out.extend_from_slice(&tail[pos..]);
            tail.clear();
            injected = true;
            if out_tx.send(Bytes::from(out)).await.is_err() {
                return;
            }
        } else if tail.len() > keep_len {
            let flush_len = tail.len() - keep_len;
            let remainder = tail.split_off(flush_len);
            let to_send = std::mem::replace(&mut tail, remainder);
            if out_tx.send(Bytes::from(to_send)).await.is_err() {
                return;
            }
        }
    }

    if !injected {
        if tail.is_empty() {
            let _ = out_tx
                .send(Bytes::from_static(DEV_CLIENT_TAG.as_bytes()))
                .await;
        } else {
            let mut out = tail;
            out.extend_from_slice(DEV_CLIENT_TAG.as_bytes());
            let _ = out_tx.send(Bytes::from(out)).await;
        }
    } else if !tail.is_empty() {
        let _ = out_tx.send(Bytes::from(tail)).await;
    }
}

fn find_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

fn backend_unavailable_response(backend_port: u16) -> Response<ChannelBody> {
    let body = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>Kelva Dev Server</title></head>\
         <body data-kelva-waiting=\"1\" style=\"font-family:system-ui,sans-serif;background:#111318;color:#e5e7eb;padding:2rem\">\
         <h1 style=\"font-size:1.25rem;margin:0 0 .5rem\">Waiting for backend on 127.0.0.1:{backend_port}...</h1>\
         <p style=\"color:#9ca3af;margin:0\">Compiler errors will appear here automatically.</p>\
         {DEV_CLIENT_TAG}</body></html>"
    );
    let mut resp = Response::new(ChannelBody::full(body));
    *resp.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn format_sse_event(event: &str, data_json: &str) -> String {
    let mut msg = String::with_capacity(event.len() + data_json.len() + 24);
    msg.push_str("event: ");
    msg.push_str(event);
    msg.push('\n');
    if data_json.is_empty() {
        msg.push_str("data: {}\n");
    } else {
        for line in data_json.lines() {
            msg.push_str("data: ");
            msg.push_str(line);
            msg.push('\n');
        }
    }
    msg.push('\n');
    msg
}

fn percent_encode_header(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}
