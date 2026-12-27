use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::header;
use http::{HeaderMap, HeaderValue, Request, Response};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use kelva::SsrContext;
use kelva::transport::{
    RouteMeta, SsrStreamBody, anonymous_client_id, run_after_guard_route, status_text_response,
};
use kelva_hyper::prelude::*;
#[cfg(unix)]
use tokio::net::UnixStream;

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload, VaultPayload)]
struct ServerCookieData {
    user: String,
    level: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MiddlewareTrace(String);

#[derive(Debug, Default)]
struct MockApp {
    hits: AtomicUsize,
}

impl KelvaService for MockApp {
    fn handle(
        self: Arc<Self>,
        req: Request<kelva_hyper::Incoming>,
        runtime: Arc<ServerRuntime>,
    ) -> Pin<Box<dyn Future<Output = Response<SsrStreamBody>> + Send>> {
        Box::pin(async move {
            let count = self.hits.fetch_add(1, Ordering::Relaxed) + 1;
            let (parts, _body) = req.into_parts();
            if parts.uri.path() == "/ssr-page" {
                let meta = RouteMeta {
                    route_path: Some("/ssr-page"),
                    assets: Some(&runtime.assets),
                    default_title: "SSR",
                    default_description: None,
                    static_head: None,
                    layout_header: None,
                    layout_chain: &[],
                    events: "",
                    not_found: false,
                    build_hash: 1,
                    channel_capacity: 8,
                    cache_control: Some("public, max-age=30"),
                    cache_ttl_secs: Some(30),
                    uses_handles: false,
                };
                return run_after_guard_route(
                    meta,
                    parts.headers,
                    parts.uri,
                    false,
                    anonymous_client_id(),
                    Arc::clone(&runtime.handle_codec),
                    |ctx: &mut SsrContext, _t, _d, _h| {
                        ctx.write_raw(b"<!DOCTYPE html><html><head></head><body>");
                    },
                    async move |page_ctx| {
                        let peer = page_ctx
                            .peer_addr()
                            .map_or_else(|| "none".to_owned(), |a| a.to_string());
                        let mw = page_ctx
                            .extensions()
                            .get::<MiddlewareTrace>()
                            .map_or("no-mw", |t| t.0.as_str())
                            .to_owned();
                        Ok(RouteOutput::Render {
                            props: format!("hit={count};peer={peer};mw={mw}"),
                            head: Some(
                                DocumentHead::with_title("SSR")
                                    .with_inline_script("window.__PER_ROUTE__ = 99;"),
                            ),
                            status: None,
                            headers: HeaderMap::new(),
                        })
                    },
                    |ctx, body_str, _is_stream, _swap| {
                        ctx.write_str_raw(body_str);
                    },
                )
                .await;
            }
            status_text_response(StatusCode::NOT_FOUND, "not found")
        })
    }
}

#[cfg(unix)]
async fn send_http1_over_pair<H, Fut>(
    handler: H,
    peer: SocketAddr,
    method: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, String)
where
    H: Fn(Request<kelva_hyper::Incoming>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = std::result::Result<Response<SsrStreamBody>, std::convert::Infallible>>
        + Send
        + 'static,
{
    let (client_stream, server_stream) = UnixStream::pair().expect("unix stream pair");
    tokio::spawn(async move {
        let svc = service_fn(move |mut req: Request<kelva_hyper::Incoming>| {
            req.extensions_mut().insert(peer);
            handler(req)
        });
        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(server_stream), svc)
            .await;
    });

    let mut raw_req =
        format!("{method} {uri} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        raw_req.push_str(k);
        raw_req.push_str(": ");
        raw_req.push_str(v);
        raw_req.push_str("\r\n");
    }
    raw_req.push_str("\r\n");

    let req_bytes = raw_req.as_bytes();
    let mut written = 0usize;
    while written < req_bytes.len() {
        client_stream.writable().await.expect("writable");
        match client_stream.try_write(&req_bytes[written..]) {
            Ok(n) => written += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("write error: {e}"),
        }
    }

    let mut resp_bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        client_stream.readable().await.expect("readable");
        match client_stream.try_read(&mut buf) {
            Ok(0) => break,
            Ok(n) => resp_bytes.extend_from_slice(&buf[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("read error: {e}"),
        }
    }

    let split_pos = resp_bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP response header delimiter");
    let head_str = std::str::from_utf8(&resp_bytes[..split_pos]).expect("utf8 headers");
    let body_raw = &resp_bytes[split_pos + 4..];

    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let code_str = status_line.split_whitespace().nth(1).expect("status code");
    let status = StatusCode::from_u16(code_str.parse::<u16>().unwrap()).unwrap();

    let mut headers = HeaderMap::new();
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let hname = header::HeaderName::from_bytes(name.trim().as_bytes()).unwrap();
            let hval = HeaderValue::from_str(val.trim()).unwrap();
            headers.append(hname, hval);
        }
    }

    let is_chunked = headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
    let body_decoded = if is_chunked {
        decode_chunked_body(body_raw)
    } else {
        body_raw.to_vec()
    };

    (
        status,
        headers,
        String::from_utf8_lossy(&body_decoded).into_owned(),
    )
}

#[cfg(unix)]
fn decode_chunked_body(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(crlf) = raw.windows(2).position(|w| w == b"\r\n") {
        let len_str = std::str::from_utf8(&raw[..crlf]).unwrap_or("0");
        let len_hex = len_str.split(';').next().unwrap_or("0").trim();
        let chunk_len = usize::from_str_radix(len_hex, 16).unwrap_or(0);
        raw = &raw[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        out.extend_from_slice(&raw[..chunk_len]);
        raw = &raw[chunk_len + 2..];
    }
    out
}

#[cfg(unix)]
#[tokio::test]
async fn server_routes_middleware_peer_addr_cookies_csp_and_response_cache() {
    let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 42424);

    let default_head = DocumentHead::default().with_inline_script("window.__STARTUP__ = 1;");
    let security = SecurityHeaders::default()
        .with_csp("default-src 'self'; script-src 'self'")
        .with_csp_script_hashes();

    let handler = Server::new(MockApp::default())
        .keyring(Keyring::new(1, [0x55; 32]))
        .default_head(default_head)
        .security_headers(security)
        .response_cache(ResponseCacheConfig::new().with_max_entries(16))
        .middleware(|mut req, next| async move {
            if req.uri().path() == "/blocked" {
                return (StatusCode::FORBIDDEN, "blocked-by-mw").into_route_response();
            }
            req.extensions_mut()
                .insert(MiddlewareTrace("mw1".to_owned()));
            let mut resp = next.run(req).await;
            resp.headers_mut()
                .insert("x-mw-order", HeaderValue::from_static("1"));
            resp
        })
        .middleware(|mut req, next| async move {
            let prev = req
                .extensions()
                .get::<MiddlewareTrace>()
                .map_or("", |m| m.0.as_str())
                .to_owned();
            req.extensions_mut()
                .insert(MiddlewareTrace(format!("{prev}->mw2")));
            next.run(req).await
        })
        .route(Method::GET, "/ping", |_req, _ctx| async { "pong" })
        .route(Method::POST, "/echo-ext", |_req, ctx| async move {
            let trace = ctx
                .extension::<MiddlewareTrace>()
                .map_or("missing", |t| t.0.as_str())
                .to_owned();
            (StatusCode::CREATED, trace)
        })
        .route(
            Method::POST,
            "/__ctl/:action/*rest",
            |_req, mut ctx| async move {
                let action = ctx.param("action").unwrap_or("").to_owned();
                let rest = ctx.param("rest").unwrap_or("").to_owned();
                let q = ctx
                    .query_param("note")
                    .map_or_else(String::new, std::borrow::Cow::into_owned);
                let peer_str = ctx
                    .peer_addr()
                    .map_or_else(|| "none".to_owned(), |p| p.to_string());
                ctx.seal_cookie(
                    "srv_ck",
                    &ServerCookieData {
                        user: action.clone(),
                        level: 9,
                    },
                    300,
                )?;
                Ok::<_, Error>(format!("action={action};rest={rest};q={q};peer={peer_str}"))
            },
        )
        .route(Method::GET, "/read-cookie", |_req, ctx| async move {
            match ctx.open_cookie::<ServerCookieData>("srv_ck")? {
                Some(data) => Ok::<_, Error>(format!("user={};level={}", data.user, data.level)),
                None => Ok::<_, Error>("empty".to_owned()),
            }
        })
        .route(Method::GET, "/into-req-ctx", |_req, mut ctx| async move {
            ctx.set_cookie("staged=1; Path=/")?;
            let _req_ctx = ctx.into_request_context();
            Ok::<_, Error>("ok".to_owned())
        })
        .into_handler()
        .expect("into_handler");

    // 1. Middleware short-circuit still receives security headers.
    let (status, headers, body) =
        send_http1_over_pair(handler.clone(), peer, "GET", "/blocked", &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, "blocked-by-mw");
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );

    // 2. Custom GET route + HEAD fallback + outer middleware response header.
    let (status, headers, body) =
        send_http1_over_pair(handler.clone(), peer, "GET", "/ping", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "pong");
    assert_eq!(headers.get("x-mw-order").unwrap(), "1");

    let (head_status, _, head_body) =
        send_http1_over_pair(handler.clone(), peer, "HEAD", "/ping", &[]).await;
    assert_eq!(head_status, StatusCode::OK);
    assert_eq!(head_body, "");

    // 3. Route seeing chained middleware extensions.
    let (status, _, body) =
        send_http1_over_pair(handler.clone(), peer, "POST", "/echo-ext", &[]).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body, "mw1->mw2");

    // 4. Parameterized + splat route with query decoding, peer_addr, and seal_cookie -> open_cookie.
    let (status, headers, body) = send_http1_over_pair(
        handler.clone(),
        peer,
        "POST",
        "/__ctl/release/slot-a/sub%201?note=hi+there",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        "action=release;rest=slot-a/sub 1;q=hi there;peer=127.0.0.1:42424"
    );
    let cookie_pair = headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let (status, _, body) = send_http1_over_pair(
        handler.clone(),
        peer,
        "GET",
        "/read-cookie",
        &[("Cookie", &cookie_pair)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "user=release;level=9");

    // 4b. RouteContext::into_request_context flushes staged response headers.
    let (status, headers, body) =
        send_http1_over_pair(handler.clone(), peer, "GET", "/into-req-ctx", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok");
    assert_eq!(headers.get(header::SET_COOKIE).unwrap(), "staged=1; Path=/");

    // 5. Fallthrough to KelvaService: verifies peer_addr + middleware extensions in PageContext,
    //    per-route + startup CSP script hashes merged, AND response cache serving second request.
    let (status1, headers1, body1) =
        send_http1_over_pair(handler.clone(), peer, "GET", "/ssr-page", &[]).await;
    assert_eq!(status1, StatusCode::OK);
    assert!(
        body1.contains("hit=1;peer=127.0.0.1:42424;mw=mw1->mw2"),
        "got {body1}"
    );

    let csp = headers1
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    let startup_hash = SecurityHeaders::hash_inline_script("window.__STARTUP__ = 1;");
    let route_hash = SecurityHeaders::hash_inline_script("window.__PER_ROUTE__ = 99;");
    assert!(csp.contains(&startup_hash), "missing startup hash in {csp}");
    assert!(csp.contains(&route_hash), "missing per-route hash in {csp}");

    let (status2, headers2, body2) =
        send_http1_over_pair(handler.clone(), peer, "GET", "/ssr-page", &[]).await;
    assert_eq!(status2, StatusCode::OK);
    assert_eq!(body2, body1);
    assert_eq!(
        headers2.get(header::CONTENT_SECURITY_POLICY),
        headers1.get(header::CONTENT_SECURITY_POLICY)
    );

    // 6. Verify disable_response_cache() bypasses response caching.
    let uncached_handler = Server::new(MockApp::default())
        .keyring(Keyring::new(1, [0x55; 32]))
        .disable_response_cache()
        .into_handler()
        .expect("into_handler");
    let (_, _, ub1) =
        send_http1_over_pair(uncached_handler.clone(), peer, "GET", "/ssr-page", &[]).await;
    let (_, _, ub2) = send_http1_over_pair(uncached_handler, peer, "GET", "/ssr-page", &[]).await;
    assert!(ub1.contains("hit=1;"));
    assert!(ub2.contains("hit=2;"));
}

#[cfg(unix)]
#[tokio::test]
async fn custom_router_secure_cookie_peer_addr_override_and_sync_middleware_panic() {
    let raw_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41000);
    let proxied_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)), 52000);
    let codec = Arc::new(kelva::HandleCodec::new(Keyring::new(1, [0x77; 32])));

    // Mint insecure (kv_cid) and secure (__Host-kv_cid) cookies with the same codec.
    let dev_cid =
        kelva::transport::extract_or_mint_signed_client_id(&HeaderMap::new(), false, &codec);
    let dev_cookie_pair = dev_cid
        .set_cookie
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let secure_cid =
        kelva::transport::extract_or_mint_signed_client_id(&HeaderMap::new(), true, &codec);
    let secure_cookie_pair = secure_cid
        .set_cookie
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // 1. Default secure_cookie(true): CustomRouter rejects insecure kv_cid and accepts __Host-kv_cid.
    //    Also tests PeerAddr override taking precedence over raw SocketAddr on custom and SSR routes.
    let secure_handler = Server::new(MockApp::default())
        .handle_codec(Arc::clone(&codec))
        .disable_response_cache()
        .middleware(move |mut req, next| async move {
            req.extensions_mut().insert(PeerAddr(proxied_peer));
            next.run(req).await
        })
        .route(Method::GET, "/actor", |_req, ctx| async move {
            let has_actor = ctx.actor_hash() != [0u8; 32];
            let peer_str = ctx
                .peer_addr()
                .map_or_else(|| "none".to_owned(), |p| p.to_string());
            format!("actor={has_actor};peer={peer_str}")
        })
        .into_handler()
        .expect("into_handler");

    let (status, _, body) = send_http1_over_pair(
        secure_handler.clone(),
        raw_peer,
        "GET",
        "/actor",
        &[("Cookie", &dev_cookie_pair)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, format!("actor=false;peer={proxied_peer}"));

    let (status, _, body) = send_http1_over_pair(
        secure_handler.clone(),
        raw_peer,
        "GET",
        "/actor",
        &[("Cookie", &secure_cookie_pair)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, format!("actor=true;peer={proxied_peer}"));

    let (status, _, ssr_body) =
        send_http1_over_pair(secure_handler, raw_peer, "GET", "/ssr-page", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        ssr_body.contains(&format!("peer={proxied_peer};")),
        "got {ssr_body}"
    );

    // 2. secure_cookie(false): CustomRouter accepts kv_cid and ignores __Host-kv_cid.
    let insecure_handler = Server::new(MockApp::default())
        .handle_codec(Arc::clone(&codec))
        .secure_cookie(false)
        .route(Method::GET, "/actor", |_req, ctx| async move {
            let has_actor = ctx.actor_hash() != [0u8; 32];
            format!("actor={has_actor}")
        })
        .into_handler()
        .expect("into_handler");

    let (status, _, body) = send_http1_over_pair(
        insecure_handler.clone(),
        raw_peer,
        "GET",
        "/actor",
        &[("Cookie", &dev_cookie_pair)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "actor=true");

    let (status, _, body) = send_http1_over_pair(
        insecure_handler,
        raw_peer,
        "GET",
        "/actor",
        &[("Cookie", &secure_cookie_pair)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "actor=false");

    // 3. Synchronous panic inside middleware closure before returning future is caught as 500.
    let panicking_handler = Server::new(MockApp::default())
        .handle_codec(codec)
        .middleware(|req, next| {
            assert!(req.uri().path() != "/sync-panic", "sync middleware panic");
            async move { next.run(req).await }
        })
        .route(Method::GET, "/sync-panic", |_req, _ctx| async { "ok" })
        .into_handler()
        .expect("into_handler");

    let (status, _, _) =
        send_http1_over_pair(panicking_handler, raw_peer, "GET", "/sync-panic", &[]).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}
