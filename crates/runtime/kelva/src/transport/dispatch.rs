use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{self, HeaderName};
use http::{HeaderMap, HeaderValue, Response, StatusCode, Uri};
use kelva_kbp::HandleCodec;
use kelva_kbp::stream::{encode_boundary_error, encode_stream_end};
use tokio::sync::mpsc;

use crate::assets::AssetConfig;
use crate::context::{
    PageContext, current_incoming_extensions, current_incoming_peer_addr,
    with_incoming_request_scope_shared,
};
use crate::error::{Error, Result};
use crate::head::{DocumentHead, HeadLink, RouteOutput, resolve_title};
use crate::ssr::SsrContext;
use crate::transport::body::SsrStreamBody;
use crate::transport::cookie::{
    CACHE_TTL_RESPONSE_HEADER, ClientIdResolution, EVENTS_RESPONSE_HEADER, HEAD_RESPONSE_HEADER,
    LAYOUT_RESPONSE_HEADER, SWAP_DEPTH_RESPONSE_HEADER, TITLE_RESPONSE_HEADER, resolve_swap_depth,
};
use crate::transport::manifest::{build_head_assets, resolve_asset_url_with_snapshot};
use crate::transport::response::{
    apply_extra_headers, redirect_response, status_text_response, stream_response_with_cache,
    title_header_value,
};
use crate::transport::security::{RouteCspHashes, SecurityHeaders};

#[cfg(any(debug_assertions, feature = "dev-json"))]
use std::fmt::Write as _;

#[cfg(any(debug_assertions, feature = "dev-json"))]
use kelva_kbp::extract_kbp_handles;

#[cfg(any(debug_assertions, feature = "dev-json"))]
use crate::ssr::dev_json::{ToDevIrJson, write_dev_json_str};

#[cfg(any(debug_assertions, feature = "dev-json"))]
use crate::transport::dev::dev_props_json_response;

pub struct CatchUnwindFuture<F> {
    inner: Option<Pin<Box<F>>>,
}

impl<F> fmt::Debug for CatchUnwindFuture<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatchUnwindFuture")
            .field("active", &self.inner.is_some())
            .finish()
    }
}

impl<F: Future> CatchUnwindFuture<F> {
    pub fn new(fut: F) -> Self {
        Self {
            inner: Some(Box::pin(fut)),
        }
    }
}

impl<F: Future> Future for CatchUnwindFuture<F> {
    type Output = std::result::Result<F::Output, Box<dyn Any + Send>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let Some(mut fut) = this.inner.take() else {
            return Poll::Pending;
        };
        match catch_unwind(AssertUnwindSafe(|| fut.as_mut().poll(cx))) {
            Ok(Poll::Ready(out)) => Poll::Ready(Ok(out)),
            Ok(Poll::Pending) => {
                this.inner = Some(fut);
                Poll::Pending
            }
            Err(payload) => {
                let _ = catch_unwind(AssertUnwindSafe(|| drop(fut)));
                Poll::Ready(Err(payload))
            }
        }
    }
}

pub fn catch_unwind_future<F: Future>(f: F) -> CatchUnwindFuture<F> {
    CatchUnwindFuture::new(f)
}

#[derive(Debug, Clone, Copy)]
pub struct DocumentAssets<'a> {
    pub config: &'a AssetConfig,
    pub stylesheet: Option<&'a str>,
    pub extra_stylesheets: &'a [&'a str],
    pub loader: &'a str,
    pub nav: Option<&'a str>,
    pub prefetch: Option<&'a str>,
    pub build_hash: u32,
    pub events: &'a str,
    pub route_path: Option<&'a str>,
    pub preloads: &'a [&'a str],
}

fn resolve_head_link_href<'a>(
    assets: &AssetConfig,
    snap: Option<&super::manifest::ParsedManifest>,
    href: &'a str,
) -> Option<Cow<'a, str>> {
    if href.starts_with('/')
        || href.starts_with("http://")
        || href.starts_with("https://")
        || href.starts_with("//")
    {
        return Some(Cow::Borrowed(href));
    }
    Some(Cow::Owned(assets.url_for(snap?.resolve_entry(href)?)))
}

pub fn write_document_head(
    ctx: &mut SsrContext,
    default_title: &str,
    default_description: Option<&str>,
    head: Option<&DocumentHead>,
    assets: &DocumentAssets<'_>,
) {
    let default_head = assets.config.default_head();
    let snap = assets
        .config
        .manifest()
        .map(super::manifest::AssetManifest::snapshot);
    let resolve_link_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>> =
        &|href| resolve_head_link_href(assets.config, snap.as_deref(), href);

    let lang = head
        .and_then(|h| h.lang.as_deref())
        .or_else(|| default_head.and_then(|h| h.lang.as_deref()))
        .unwrap_or("en");
    ctx.write_raw(b"<!DOCTYPE html><html lang=\"");
    ctx.write_escaped(lang);
    ctx.write_raw(
        b"\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">",
    );
    let empty = DocumentHead::default();
    let effective = head.unwrap_or(&empty);
    effective.write_head_prefix_with_defaults(
        default_head,
        default_title,
        default_description,
        resolve_link_href,
        &mut ctx.html_buf,
    );

    if let Some(snap) = snap.as_deref() {
        snap.write_document_head_assets(ctx, assets);
    } else {
        let html = build_head_assets(None, assets);
        ctx.write_raw(&html);
    }

    effective.write_head_suffix_with_defaults(default_head, resolve_link_href, &mut ctx.html_buf);

    ctx.write_raw(b"</head><body>");
}

#[derive(Debug, Clone, Copy)]
pub struct RouteMeta<'a> {
    pub route_path: Option<&'static str>,
    pub assets: Option<&'a AssetConfig>,
    pub default_title: &'static str,
    pub default_description: Option<&'static str>,
    pub static_head: Option<&'a DocumentHead>,
    pub layout_header: Option<&'static str>,
    pub layout_chain: &'static [&'static str],
    pub events: &'static str,
    pub not_found: bool,
    pub build_hash: u32,
    pub channel_capacity: usize,
    pub cache_control: Option<&'static str>,
    pub cache_ttl_secs: Option<u32>,
    pub uses_handles: bool,
}

pub fn route_error_response(
    err: &Error,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    let mut resp = status_text_response(err.status(), err.public_message().to_owned());
    if let Some(cookie) = set_cookie {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    apply_extra_headers(resp.headers_mut(), extra_headers);
    resp
}

struct RouteResponseParts<'a> {
    is_stream: bool,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
    status: StatusCode,
    layout_header: Option<&'static str>,
    title: Option<&'a str>,
    head_header: Option<HeaderValue>,
    link_header: Option<HeaderValue>,
    swap_depth: Option<usize>,
    events: &'a str,
    cache_control: Option<&'a str>,
    cache_ttl_secs: Option<u32>,
    uses_handles: bool,
    inline_script_hashes: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn finalize_route_response(
    is_stream: bool,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
    status: StatusCode,
    layout_header: Option<&'static str>,
    title: Option<&str>,
) -> Response<SsrStreamBody> {
    finalize_route_response_parts(RouteResponseParts {
        is_stream,
        body,
        set_cookie,
        extra_headers,
        status,
        layout_header,
        title,
        head_header: None,
        link_header: None,
        swap_depth: None,
        events: "",
        cache_control: None,
        cache_ttl_secs: None,
        uses_handles: false,
        inline_script_hashes: Vec::new(),
    })
}

fn finalize_route_response_parts(parts: RouteResponseParts<'_>) -> Response<SsrStreamBody> {
    let has_set_cookie =
        parts.set_cookie.is_some() || parts.extra_headers.contains_key(header::SET_COOKIE);
    let no_store = has_set_cookie || parts.uses_handles;
    let mut resp = stream_response_with_cache(
        parts.is_stream,
        parts.body,
        parts.set_cookie,
        no_store,
        parts.cache_control,
    );
    *resp.status_mut() = parts.status;
    apply_extra_headers(resp.headers_mut(), parts.extra_headers);
    if !parts.inline_script_hashes.is_empty() {
        resp.extensions_mut()
            .insert(RouteCspHashes(parts.inline_script_hashes));
    }
    if let Some(layout) = parts.layout_header {
        resp.headers_mut().insert(
            HeaderName::from_static(LAYOUT_RESPONSE_HEADER),
            HeaderValue::from_static(layout),
        );
    }
    if !parts.is_stream
        && let Some(link_val) = parts.link_header
    {
        resp.headers_mut().insert(header::LINK, link_val);
    }
    if parts.is_stream {
        if let Some(depth) = parts.swap_depth {
            resp.headers_mut().insert(
                HeaderName::from_static(SWAP_DEPTH_RESPONSE_HEADER),
                HeaderValue::from(depth),
            );
        }
        if !parts.events.is_empty()
            && let Ok(val) = HeaderValue::from_str(parts.events)
        {
            resp.headers_mut()
                .insert(HeaderName::from_static(EVENTS_RESPONSE_HEADER), val);
        }
        if let Some(title_val) = parts.title.and_then(title_header_value) {
            resp.headers_mut()
                .insert(HeaderName::from_static(TITLE_RESPONSE_HEADER), title_val);
        }
        if let Some(head_val) = parts.head_header {
            resp.headers_mut()
                .insert(HeaderName::from_static(HEAD_RESPONSE_HEADER), head_val);
        }
        let cc_forbids_cache = resp
            .headers()
            .get_all(header::CACHE_CONTROL)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(','))
            .any(|dir| {
                let name = dir.split('=').next().unwrap_or("").trim();
                name.eq_ignore_ascii_case("no-store") || name.eq_ignore_ascii_case("no-cache")
            });
        if !no_store
            && !cc_forbids_cache
            && let Some(ttl) = parts.cache_ttl_secs
        {
            resp.headers_mut().insert(
                HeaderName::from_static(CACHE_TTL_RESPONSE_HEADER),
                HeaderValue::from(ttl),
            );
        }
    }
    resp
}

fn compute_route_script_hashes(
    is_stream: bool,
    head: Option<&DocumentHead>,
    static_head: Option<&DocumentHead>,
) -> Vec<String> {
    if is_stream {
        return Vec::new();
    }
    let Some(effective) = head.or(static_head) else {
        return Vec::new();
    };
    if effective.inline_scripts.is_empty() {
        return Vec::new();
    }
    SecurityHeaders::hash_inline_scripts(&effective.inline_scripts)
}

fn compute_head_header(meta: &RouteMeta<'_>, head: Option<&DocumentHead>) -> Option<HeaderValue> {
    compute_head_header_parts(
        meta.assets,
        meta.route_path,
        meta.default_title,
        meta.default_description,
        head,
    )
}

fn compute_link_header(meta: &RouteMeta<'_>, head: Option<&DocumentHead>) -> Option<HeaderValue> {
    let assets = meta.assets?;
    let default_head = assets.default_head();
    let snap = assets
        .manifest()
        .map(super::manifest::AssetManifest::snapshot);
    let resolve_link_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>> =
        &|href| resolve_head_link_href(assets, snap.as_deref(), href);

    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();

    if let Some(snap) = snap.as_deref() {
        for href in snap.external_stylesheet_urls(assets, meta.route_path) {
            if seen.insert(format!("preload:{href}")) {
                if !out.is_empty() {
                    out.push_str(", ");
                }
                out.push('<');
                out.push_str(&href);
                out.push_str(">; rel=preload; as=style");
            }
        }
    }

    let empty = DocumentHead::default();
    head.unwrap_or(&empty).write_early_hint_links_with_defaults(
        default_head,
        resolve_link_href,
        &mut seen,
        &mut out,
    );

    (!out.is_empty())
        .then(|| HeaderValue::from_str(&out).ok())
        .flatten()
}

fn compute_head_header_parts(
    assets: Option<&AssetConfig>,
    route_path: Option<&str>,
    default_title: &str,
    default_description: Option<&str>,
    head: Option<&DocumentHead>,
) -> Option<HeaderValue> {
    let default_head = assets.and_then(AssetConfig::default_head);
    let route_stylesheet_links: Vec<HeadLink> = assets
        .and_then(|assets| {
            let route_path = route_path?;
            let manifest = assets.manifest()?;
            let snap = manifest.snapshot();
            let styles = snap.route_stylesheets(route_path)?;
            Some(
                styles
                    .iter()
                    .map(|spec| {
                        HeadLink::new(
                            "stylesheet",
                            resolve_asset_url_with_snapshot(assets, Some(&snap), spec),
                        )
                    })
                    .collect(),
            )
        })
        .unwrap_or_default();

    let empty = DocumentHead::default();
    let effective = head.unwrap_or(&empty);
    effective.to_head_header_value_with_defaults(
        default_head,
        default_title,
        default_description,
        &route_stylesheet_links,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_route_render(
    meta: &RouteMeta<'_>,
    is_stream: bool,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
    head: Option<&DocumentHead>,
    status: Option<StatusCode>,
    swap_depth: usize,
) -> Response<SsrStreamBody> {
    let default_head = meta.assets.and_then(AssetConfig::default_head);
    let effective_head = head.or(meta.static_head);
    let resolved_title = resolve_title(
        effective_head.and_then(|h| h.title.as_deref()),
        default_head,
        meta.default_title,
    );
    let resolved_status = status.unwrap_or(if meta.not_found {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    });
    finalize_route_response_parts(RouteResponseParts {
        is_stream,
        body,
        set_cookie,
        extra_headers,
        status: resolved_status,
        layout_header: meta.layout_header,
        title: Some(resolved_title.as_ref()),
        head_header: is_stream
            .then(|| compute_head_header(meta, effective_head))
            .flatten(),
        link_header: (!is_stream)
            .then(|| compute_link_header(meta, effective_head))
            .flatten(),
        swap_depth: is_stream.then_some(swap_depth),
        events: meta.events,
        cache_control: meta.cache_control,
        cache_ttl_secs: meta.cache_ttl_secs,
        uses_handles: meta.uses_handles,
        inline_script_hashes: compute_route_script_hashes(is_stream, head, meta.static_head),
    })
}

fn spawn_stream_task(
    peer_addr: Option<std::net::SocketAddr>,
    incoming_extensions: Arc<http::Extensions>,
    frame_id: u16,
    is_stream: bool,
    err_tx: mpsc::Sender<Bytes>,
    fut: impl Future<Output = ()> + Send + 'static,
) {
    tokio::spawn(async move {
        let res = with_incoming_request_scope_shared(
            peer_addr,
            incoming_extensions,
            catch_unwind_future(fut),
        )
        .await;
        if res.is_err() && is_stream {
            let _ = err_tx
                .send(encode_boundary_error(frame_id, "Internal Server Error"))
                .await;
            let _ = err_tx.send(encode_stream_end()).await;
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_after_guard_inner<P, L, H, B>(
    meta: RouteMeta<'_>,
    req_headers: HeaderMap,
    uri: Uri,
    is_stream: bool,
    client: ClientIdResolution,
    handle_codec: Arc<HandleCodec>,
    write_head: H,
    load: L,
    build_body: B,
) -> Response<SsrStreamBody>
where
    H: FnOnce(&mut SsrContext, &str, Option<&str>, Option<&DocumentHead>),
    L: AsyncFnOnce(&mut PageContext<'_>) -> Result<RouteOutput<P>>,
    B: FnOnce(SsrContext, P, bool, usize) -> SsrStreamBody,
{
    let swap_depth = if is_stream {
        resolve_swap_depth(&req_headers, meta.layout_chain)
    } else {
        0
    };
    let initial_frame_id = u16::try_from(swap_depth).unwrap_or(0);
    let mut ctx = SsrContext::with_handles(
        initial_frame_id,
        meta.build_hash,
        handle_codec,
        client.actor_hash,
    );
    let mut page_ctx =
        PageContext::new(&mut ctx, req_headers, uri, client.actor_hash).with_swap_depth(swap_depth);
    let loaded = load(&mut page_ctx).await;
    let mut extra_headers = page_ctx.take_response_headers();
    drop(page_ctx);

    match loaded {
        Err(err) => route_error_response(&err, client.set_cookie, extra_headers),
        Ok(RouteOutput::Redirect {
            status,
            location,
            headers,
        }) => {
            apply_extra_headers(&mut extra_headers, headers);
            redirect_response(status, &location, client.set_cookie, extra_headers)
        }
        Ok(RouteOutput::Render {
            props,
            head,
            status,
            headers,
        }) => {
            apply_extra_headers(&mut extra_headers, headers);
            let effective_head = head.as_ref().or(meta.static_head);
            if !is_stream {
                write_head(
                    &mut ctx,
                    meta.default_title,
                    meta.default_description,
                    effective_head,
                );
            }
            let body = build_body(ctx, props, is_stream, swap_depth);
            finish_route_render(
                &meta,
                is_stream,
                body,
                client.set_cookie,
                extra_headers,
                head.as_ref(),
                status,
                swap_depth,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_after_guard_route<P, L, H, R>(
    meta: RouteMeta<'_>,
    req_headers: HeaderMap,
    uri: Uri,
    is_stream: bool,
    client: ClientIdResolution,
    handle_codec: Arc<HandleCodec>,
    write_head: H,
    load: L,
    render: R,
) -> Response<SsrStreamBody>
where
    H: FnOnce(&mut SsrContext, &str, Option<&str>, Option<&DocumentHead>),
    L: AsyncFnOnce(&mut PageContext<'_>) -> Result<RouteOutput<P>>,
    R: FnOnce(&mut SsrContext, &P, bool, usize),
{
    run_after_guard_inner(
        meta,
        req_headers,
        uri,
        is_stream,
        client,
        handle_codec,
        write_head,
        load,
        |mut ctx, props, is_stream, swap_depth| {
            render(&mut ctx, &props, is_stream, swap_depth);
            if is_stream {
                ctx.take_stream_body(true)
            } else {
                ctx.write_kbp_script_tag();
                ctx.write_raw(b"</body></html>");
                SsrStreamBody::from_bytes(ctx.take_html_bytes())
            }
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_after_guard_streaming_route<P, L, H, R, RFut>(
    meta: RouteMeta<'_>,
    req_headers: HeaderMap,
    uri: Uri,
    is_stream: bool,
    client: ClientIdResolution,
    handle_codec: Arc<HandleCodec>,
    write_head: H,
    load: L,
    render_async: R,
) -> Response<SsrStreamBody>
where
    P: Send + 'static,
    H: FnOnce(&mut SsrContext, &str, Option<&str>, Option<&DocumentHead>),
    L: AsyncFnOnce(&mut PageContext<'_>) -> Result<RouteOutput<P>>,
    R: FnOnce(SsrContext, P, bool, usize, mpsc::Sender<Bytes>) -> RFut,
    RFut: Future<Output = ()> + Send + 'static,
{
    let channel_capacity = meta.channel_capacity.max(8);
    let peer_addr = current_incoming_peer_addr();
    let incoming_extensions =
        current_incoming_extensions().unwrap_or_else(|| Arc::new(http::Extensions::new()));
    run_after_guard_inner(
        meta,
        req_headers,
        uri,
        is_stream,
        client,
        handle_codec,
        write_head,
        load,
        |ctx, props, is_stream, swap_depth| {
            let (tx, body) = SsrStreamBody::channel(channel_capacity);
            let err_tx = tx.clone();
            let fut = render_async(ctx, props, is_stream, swap_depth, tx);
            let frame_id = u16::try_from(swap_depth).unwrap_or(0);
            spawn_stream_task(
                peer_addr,
                incoming_extensions,
                frame_id,
                is_stream,
                err_tx,
                fut,
            );
            body
        },
    )
    .await
}

pub fn run_immediate_head_route<H, R, RFut>(
    meta: RouteMeta<'_>,
    is_stream: bool,
    client: ClientIdResolution,
    handle_codec: Arc<HandleCodec>,
    write_head: H,
    stream_task: R,
) -> Response<SsrStreamBody>
where
    H: FnOnce(&mut SsrContext, &str, Option<&str>, Option<&DocumentHead>) + Send + 'static,
    R: FnOnce(SsrContext, mpsc::Sender<Bytes>) -> RFut + Send + 'static,
    RFut: Future<Output = ()> + Send + 'static,
{
    let (tx, body) = SsrStreamBody::channel(meta.channel_capacity.max(8));
    let mut ctx = SsrContext::with_handles(0, meta.build_hash, handle_codec, client.actor_hash);
    let initial_head_bytes = (!is_stream).then(|| {
        write_head(
            &mut ctx,
            meta.default_title,
            meta.default_description,
            meta.static_head,
        );
        ctx.take_html_bytes()
    });
    let peer_addr = current_incoming_peer_addr();
    let incoming_extensions =
        current_incoming_extensions().unwrap_or_else(|| Arc::new(http::Extensions::new()));
    let err_tx = tx.clone();
    spawn_stream_task(
        peer_addr,
        incoming_extensions,
        0,
        is_stream,
        err_tx,
        async move {
            if let Some(head_bytes) = initial_head_bytes
                && tx.send(head_bytes).await.is_err()
            {
                return;
            }
            stream_task(ctx, tx).await;
        },
    );

    finish_route_render(
        &meta,
        is_stream,
        body,
        client.set_cookie,
        HeaderMap::new(),
        None,
        None,
        0,
    )
}

#[cfg(any(debug_assertions, feature = "dev-json"))]
#[derive(Debug, Clone, Copy)]
pub struct DevPropsMeta<'a> {
    pub route_path: &'static str,
    pub assets: Option<&'a AssetConfig>,
    pub default_title: &'static str,
    pub default_description: Option<&'static str>,
    pub layout_header: Option<&'static str>,
    pub not_found: bool,
    pub build_hash: u32,
}

#[cfg(any(debug_assertions, feature = "dev-json"))]
#[allow(clippy::too_many_arguments)]
pub async fn run_dev_props_route<P, LP, L, H, W>(
    meta: DevPropsMeta<'_>,
    req_headers: HeaderMap,
    uri: Uri,
    is_stream: bool,
    client: ClientIdResolution,
    handle_codec: Arc<HandleCodec>,
    write_head: H,
    load: L,
    write_layout_props: W,
) -> Response<SsrStreamBody>
where
    P: ToDevIrJson,
    H: FnOnce(&mut SsrContext, &str, Option<&str>, Option<&DocumentHead>),
    L: AsyncFnOnce(&mut PageContext<'_>) -> Result<RouteOutput<(P, LP)>>,
    W: FnOnce(&LP, &[&[u8]], &mut String),
{
    let mut dev_ctx = SsrContext::with_handles(0, meta.build_hash, handle_codec, client.actor_hash);
    let mut page_ctx = PageContext::new(&mut dev_ctx, req_headers, uri, client.actor_hash);
    let loaded = load(&mut page_ctx).await;
    let mut extra_headers = page_ctx.take_response_headers();
    drop(page_ctx);

    match loaded {
        Err(err) => route_error_response(&err, client.set_cookie, extra_headers),
        Ok(RouteOutput::Redirect {
            status,
            location,
            headers,
        }) => {
            apply_extra_headers(&mut extra_headers, headers);
            redirect_response(status, &location, client.set_cookie, extra_headers)
        }
        Ok(RouteOutput::Render {
            props: (props, layout_props),
            head,
            status,
            headers,
        }) => {
            apply_extra_headers(&mut extra_headers, headers);
            let head_html = if is_stream {
                String::new()
            } else {
                let mut head_ctx = SsrContext::new(0, meta.build_hash);
                write_head(
                    &mut head_ctx,
                    meta.default_title,
                    meta.default_description,
                    head.as_ref(),
                );
                String::from_utf8(head_ctx.html_buf).unwrap_or_default()
            };

            let dev_title = resolve_title(
                head.as_ref().and_then(|h| h.title.as_deref()),
                meta.assets.and_then(AssetConfig::default_head),
                meta.default_title,
            );
            let dev_head_header = if is_stream {
                compute_head_header_parts(
                    meta.assets,
                    Some(meta.route_path),
                    meta.default_title,
                    meta.default_description,
                    head.as_ref(),
                )
                .and_then(|v| v.to_str().ok().map(str::to_owned))
            } else {
                None
            };
            let default_status: u16 = if meta.not_found { 404 } else { 200 };
            let dev_status = status.map_or(default_status, |s| s.as_u16());

            let kbp_frame = dev_ctx.kbp.into_bytes();
            let handles = extract_kbp_handles(&kbp_frame);

            let mut json = String::with_capacity(512);
            json.push_str("{\"protocol_version\":1,\"route_path\":");
            write_dev_json_str(&mut json, meta.route_path);
            json.push_str(",\"title\":");
            write_dev_json_str(&mut json, &dev_title);
            json.push_str(",\"head_html\":");
            write_dev_json_str(&mut json, &head_html);
            if let Some(head_header) = dev_head_header.as_deref() {
                json.push_str(",\"head_header\":");
                write_dev_json_str(&mut json, head_header);
            }
            let _ = write!(
                json,
                ",\"build_hash\":{},\"status\":{}",
                meta.build_hash, dev_status
            );
            if let Some(layout) = meta.layout_header {
                json.push_str(",\"layout_header\":");
                write_dev_json_str(&mut json, layout);
            }
            json.push_str(",\"props\":");
            props.write_dev_ir_json_with_handles(&handles, &mut json);
            json.push_str(",\"layout_props\":[");
            write_layout_props(&layout_props, &handles, &mut json);
            json.push_str("]}");

            dev_props_json_response(json, client.set_cookie, extra_headers)
        }
    }
}
