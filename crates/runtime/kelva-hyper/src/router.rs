use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::Arc;

use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use kelva::transport::{
    CONTENT_TYPE_TEXT, SsrStreamBody, apply_extra_headers, catch_unwind_future,
    current_incoming_extensions, extract_signed_client_id, match_route_path_ref,
    route_error_response, status_response, with_incoming_request_scope_shared,
};
use kelva::{PeerAddr, RequestContext, Result};
use kelva_kbp::client_actor_hash;

use crate::server::ServerRuntime;

pub type BoxResponseFuture = Pin<Box<dyn Future<Output = Response<SsrStreamBody>> + Send>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteParams(BTreeMap<String, String>);

impl RouteParams {
    pub const fn new(params: BTreeMap<String, String>) -> Self {
        Self(params)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub const fn as_map(&self) -> &BTreeMap<String, String> {
        &self.0
    }

    pub fn into_inner(self) -> BTreeMap<String, String> {
        self.0
    }
}

/// Context passed to custom [`Server::route`](crate::Server::route) handlers.
///
/// Extensions inserted by [`Server::middleware`](crate::Server::middleware) are moved from
/// `req.extensions_mut()` into this context's shared extensions map; read them via
/// `ctx.extension::<T>()` (or via `req.extensions().get::<Arc<http::Extensions>>()`).
/// `RouteParams`, `PeerAddr`, and `SocketAddr` remain directly on `req.extensions()`.
#[derive(Debug)]
pub struct RouteContext {
    req_ctx: RequestContext,
    params: RouteParams,
    runtime: Arc<ServerRuntime>,
    shared_response_headers: Arc<std::sync::Mutex<HeaderMap>>,
}

impl RouteContext {
    pub(crate) fn new(
        req_ctx: RequestContext,
        params: RouteParams,
        runtime: Arc<ServerRuntime>,
        shared_response_headers: Arc<std::sync::Mutex<HeaderMap>>,
    ) -> Self {
        Self {
            req_ctx,
            params,
            runtime,
            shared_response_headers,
        }
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name)
    }

    pub const fn params(&self) -> &BTreeMap<String, String> {
        self.params.as_map()
    }

    pub const fn route_params(&self) -> &RouteParams {
        &self.params
    }

    pub const fn runtime(&self) -> &Arc<ServerRuntime> {
        &self.runtime
    }

    pub const fn request_context(&self) -> &RequestContext {
        &self.req_ctx
    }

    pub const fn request_context_mut(&mut self) -> &mut RequestContext {
        &mut self.req_ctx
    }

    fn flush_response_headers(&mut self) {
        let extra = self.req_ctx.take_response_headers();
        if !extra.is_empty()
            && let Ok(mut guard) = self.shared_response_headers.lock()
        {
            apply_extra_headers(&mut guard, extra);
        }
    }

    /// Consumes the `RouteContext` and returns its inner [`RequestContext`].
    ///
    /// Any response headers or cookies already added to `self` are flushed into the route
    /// response; headers or cookies added to the returned `RequestContext` afterward must be
    /// applied manually by the caller.
    pub fn into_request_context(mut self) -> RequestContext {
        self.flush_response_headers();
        std::mem::replace(
            &mut self.req_ctx,
            RequestContext::new(
                HeaderMap::new(),
                http::Uri::default(),
                [0u8; 32],
                Arc::clone(&self.runtime.handle_codec),
            ),
        )
    }
}

impl Drop for RouteContext {
    fn drop(&mut self) {
        self.flush_response_headers();
    }
}

impl Deref for RouteContext {
    type Target = RequestContext;

    fn deref(&self) -> &Self::Target {
        &self.req_ctx
    }
}

impl DerefMut for RouteContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.req_ctx
    }
}

pub trait IntoRouteResponse {
    fn into_route_response(self) -> Response<SsrStreamBody>;
}

impl IntoRouteResponse for Response<SsrStreamBody> {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        self
    }
}

impl<T: IntoRouteResponse> IntoRouteResponse for Result<T> {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        match self {
            Ok(val) => val.into_route_response(),
            Err(err) => route_error_response(&err, None, HeaderMap::new()),
        }
    }
}

impl IntoRouteResponse for StatusCode {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        status_response(self)
    }
}

fn ok_body_response(content_type: &'static str, body: SsrStreamBody) -> Response<SsrStreamBody> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .body(body)
        .expect("valid HTTP response")
}

impl IntoRouteResponse for &'static str {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        ok_body_response(CONTENT_TYPE_TEXT, SsrStreamBody::from_bytes(self))
    }
}

impl IntoRouteResponse for String {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        ok_body_response(CONTENT_TYPE_TEXT, SsrStreamBody::from_bytes(self))
    }
}

impl IntoRouteResponse for Vec<u8> {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        ok_body_response("application/octet-stream", SsrStreamBody::from_bytes(self))
    }
}

impl<T: IntoRouteResponse> IntoRouteResponse for (StatusCode, T) {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        let mut resp = self.1.into_route_response();
        *resp.status_mut() = self.0;
        resp
    }
}

impl<T: IntoRouteResponse> IntoRouteResponse for (StatusCode, HeaderMap, T) {
    fn into_route_response(self) -> Response<SsrStreamBody> {
        let mut resp = self.2.into_route_response();
        *resp.status_mut() = self.0;
        apply_extra_headers(resp.headers_mut(), self.1);
        resp
    }
}

pub trait RouteHandler: Send + Sync + 'static {
    fn call(&self, req: Request<Incoming>, ctx: RouteContext) -> BoxResponseFuture;
}

impl<F, Fut, Res> RouteHandler for F
where
    F: Fn(Request<Incoming>, RouteContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoRouteResponse,
{
    fn call(&self, req: Request<Incoming>, ctx: RouteContext) -> BoxResponseFuture {
        let shared_headers = Arc::clone(&ctx.shared_response_headers);
        let fut = (self)(req, ctx);
        Box::pin(async move {
            let mut resp = fut.await.into_route_response();
            if let Ok(mut guard) = shared_headers.lock() {
                let extra = std::mem::take(&mut *guard);
                if !extra.is_empty() {
                    apply_extra_headers(resp.headers_mut(), extra);
                }
            }
            resp
        })
    }
}

struct RouteEntry {
    method: Method,
    pattern: String,
    handler: Arc<dyn RouteHandler>,
}

#[derive(Default)]
pub(crate) struct CustomRouter {
    routes: Vec<RouteEntry>,
}

impl fmt::Debug for CustomRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomRouter")
            .field("route_count", &self.routes.len())
            .finish()
    }
}

pub(crate) enum DispatchOutcome {
    Matched(Response<SsrStreamBody>),
    Unmatched(Request<Incoming>),
}

impl CustomRouter {
    pub(crate) fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    pub(crate) fn push<H: RouteHandler>(&mut self, method: Method, pattern: String, handler: H) {
        self.routes.push(RouteEntry {
            method,
            pattern,
            handler: Arc::new(handler),
        });
    }

    fn match_request(
        &self,
        method: &Method,
        path: &str,
    ) -> Option<(Arc<dyn RouteHandler>, RouteParams)> {
        let find = |target: &Method| {
            self.routes.iter().find_map(|entry| {
                (entry.method == *target)
                    .then(|| match_route_path_ref(&entry.pattern, path))
                    .flatten()
                    .map(|params| (Arc::clone(&entry.handler), RouteParams::new(params)))
            })
        };
        find(method).or_else(|| {
            (*method == Method::HEAD)
                .then(|| find(&Method::GET))
                .flatten()
        })
    }

    pub(crate) async fn try_dispatch(
        &self,
        mut req: Request<Incoming>,
        peer_addr: Option<SocketAddr>,
        runtime: &Arc<ServerRuntime>,
    ) -> DispatchOutcome {
        if self.routes.is_empty() {
            return DispatchOutcome::Unmatched(req);
        }
        let Some((handler, params)) = self.match_request(req.method(), req.uri().path()) else {
            return DispatchOutcome::Unmatched(req);
        };

        let actor_hash =
            extract_signed_client_id(req.headers(), runtime.secure_cookie, &runtime.handle_codec)
                .map_or([0u8; 32], |cid| client_actor_hash(cid.as_bytes()));

        let existing_shared = req
            .extensions_mut()
            .remove::<Arc<http::Extensions>>()
            .or_else(current_incoming_extensions);
        let mut ext = std::mem::take(req.extensions_mut());
        let saved_sock = ext.remove::<SocketAddr>();
        let saved_peer = ext.remove::<PeerAddr>();
        let shared_extensions = if ext.is_empty()
            && let Some(existing) = existing_shared
        {
            existing
        } else {
            if let Some(s) = saved_sock {
                ext.insert(s);
            }
            if let Some(p) = saved_peer {
                ext.insert(p);
            }
            ext.insert(params.clone());
            if let Some(addr) = peer_addr {
                if ext.get::<SocketAddr>().is_none() {
                    ext.insert(addr);
                }
                if ext.get::<PeerAddr>().is_none() {
                    ext.insert(PeerAddr(addr));
                }
            }
            Arc::new(ext)
        };

        req.extensions_mut().insert(params.clone());
        if let Some(addr) = peer_addr {
            req.extensions_mut().insert(addr);
            req.extensions_mut().insert(PeerAddr(addr));
        }
        req.extensions_mut().insert(Arc::clone(&shared_extensions));

        let req_ctx = RequestContext::new(
            req.headers().clone(),
            req.uri().clone(),
            actor_hash,
            Arc::clone(&runtime.handle_codec),
        )
        .with_peer_addr(peer_addr)
        .with_shared_extensions(Arc::clone(&shared_extensions));

        let shared_response_headers = Arc::new(std::sync::Mutex::new(HeaderMap::new()));
        let route_ctx = RouteContext::new(
            req_ctx,
            params,
            Arc::clone(runtime),
            shared_response_headers,
        );
        let fut = with_incoming_request_scope_shared(
            peer_addr,
            shared_extensions,
            catch_unwind_future(async move { handler.call(req, route_ctx).await }),
        );
        let resp = match fut.await {
            Ok(mut resp) => {
                if !resp.headers().contains_key(header::CACHE_CONTROL) {
                    resp.headers_mut()
                        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                }
                resp
            }
            Err(_) => status_response(StatusCode::INTERNAL_SERVER_ERROR),
        };
        DispatchOutcome::Matched(resp)
    }
}

type BoxInnerDispatch = Arc<dyn Fn(Request<Incoming>) -> BoxResponseFuture + Send + Sync>;

pub struct Next {
    middlewares: Arc<[Arc<dyn Middleware>]>,
    index: usize,
    terminal: BoxInnerDispatch,
}

impl fmt::Debug for Next {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Next")
            .field("index", &self.index)
            .field(
                "remaining",
                &self.middlewares.len().saturating_sub(self.index),
            )
            .finish_non_exhaustive()
    }
}

impl Next {
    pub(crate) fn new(middlewares: Arc<[Arc<dyn Middleware>]>, terminal: BoxInnerDispatch) -> Self {
        Self {
            middlewares,
            index: 0,
            terminal,
        }
    }

    pub async fn run(mut self, req: Request<Incoming>) -> Response<SsrStreamBody> {
        catch_unwind_future(async move {
            if let Some(mw) = self.middlewares.get(self.index).cloned() {
                self.index += 1;
                mw.handle(req, self).await
            } else {
                (self.terminal)(req).await
            }
        })
        .await
        .unwrap_or_else(|_| status_response(StatusCode::INTERNAL_SERVER_ERROR))
    }
}

pub trait Middleware: Send + Sync + 'static {
    fn handle(&self, req: Request<Incoming>, next: Next) -> BoxResponseFuture;
}

impl<F, Fut, Res> Middleware for F
where
    F: Fn(Request<Incoming>, Next) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoRouteResponse,
{
    fn handle(&self, req: Request<Incoming>, next: Next) -> BoxResponseFuture {
        let fut = (self)(req, next);
        Box::pin(async move { fut.await.into_route_response() })
    }
}
