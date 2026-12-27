use std::convert::Infallible;
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::future::Future;
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use kelva::transport::{
    AssetManifest, CacheServeResult, CompiledSecurityHeaders, DEFAULT_PUBLIC_CACHE_CONTROL,
    ResponseCacheConfig, ResponseCacheKey, SecurityHeaders, SsrStreamBody, StaticDir,
    StaticResponseCache, catch_unwind_future, ensure_vary_accept_encoding, is_dev_props_request,
    serve_embedded_root_with_headers, serve_embedded_with_headers, status_response,
    status_text_response, with_incoming_request_scope_shared,
};
use kelva::{AssetConfig, DocumentHead, Error, PeerAddr, Result};
use kelva_kbp::{HandleCodec, KEY_LEN, Keyring, decode_hex_array, derive_key};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};

use crate::router::{
    CustomRouter, DispatchOutcome, IntoRouteResponse, Middleware, Next, RouteContext,
};

const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const DEFAULT_PORT: u16 = 4173;
const DEFAULT_HEALTHZ_PATH: &str = "/healthz";
const DEFAULT_MAX_CONNECTIONS: usize = 4096;
const DEFAULT_HEADER_READ_TIMEOUT_SECS: u64 = 10;
const DEFAULT_KEEP_ALIVE_TIMEOUT_SECS: u64 = 60;
const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 30;
const ACCEPT_ERROR_BACKOFF_MS: u64 = 50;
const SECRET_KEY_ENV: &str = "KELVA_SECRET_KEY";
const SERVE_STATIC_ENV: &str = "KELVA_SERVE_STATIC";
const DEV_STDIN_SHUTDOWN_ENV: &str = "KELVA_DEV_STDIN_SHUTDOWN";
const ENV_MASTER_KEY_CTX: &str = "kelva v1 env-master-key";
#[cfg(debug_assertions)]
const DEV_FALLBACK_KEY_CTX: &str = "kelva v1 dev-fallback-key";
const MISSING_KEY_MSG: &str = "KELVA_SECRET_KEY must be set in release builds or configured via Server::keyring / Server::handle_codec";

type BoxHandlerFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Response<SsrStreamBody>, Infallible>> + Send>>;
type BoxShutdownFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Debug, Clone)]
pub enum StaticAssets {
    Dir(PathBuf),
    Embedded(&'static [(&'static str, &'static [u8])]),
}

#[derive(Debug, Clone)]
enum ResolvedStaticAssets {
    Dir(StaticDir),
    Embedded(&'static [(&'static str, &'static [u8])]),
}

impl ResolvedStaticAssets {
    fn from_static(assets: StaticAssets) -> Self {
        match assets {
            StaticAssets::Dir(dir) => Self::Dir(StaticDir::new(dir)),
            StaticAssets::Embedded(files) => Self::Embedded(files),
        }
    }

    async fn serve(
        &self,
        prefix: Option<&str>,
        req: &Request<Incoming>,
    ) -> Option<Response<SsrStreamBody>> {
        match (self, prefix) {
            (Self::Dir(dir), Some(p)) => {
                dir.serve_async_with_headers(p, req.method(), req.uri().path(), req.headers())
                    .await
            }
            (Self::Dir(dir), None) => {
                dir.serve_root_async_with_headers(req.method(), req.uri().path(), req.headers())
                    .await
            }
            (Self::Embedded(files), Some(p)) => {
                serve_embedded_with_headers(p, files, req.method(), req.uri().path(), req.headers())
            }
            (Self::Embedded(files), None) => serve_embedded_root_with_headers(
                files,
                req.method(),
                req.uri().path(),
                req.headers(),
            ),
        }
    }
}

struct HandlerState<S> {
    app: Arc<S>,
    runtime: Arc<ServerRuntime>,
    router: CustomRouter,
    middlewares: Arc<[Arc<dyn Middleware>]>,
    static_assets: Option<ResolvedStaticAssets>,
    public_assets: Option<ResolvedStaticAssets>,
    static_prefix: String,
    healthz_path: Option<String>,
    security_headers: Option<CompiledSecurityHeaders>,
    default_cache_control: Option<HeaderValue>,
    response_cache: StaticResponseCache,
}

impl<S> HandlerState<S> {
    fn apply_security<B>(&self, resp: &mut Response<B>) {
        if let Some(sec) = &self.security_headers {
            sec.apply_response_with_assets(resp, &self.runtime.assets);
        }
    }
}

fn extract_peer_addr(req: &Request<Incoming>, fallback: Option<SocketAddr>) -> Option<SocketAddr> {
    req.extensions()
        .get::<PeerAddr>()
        .map(|p| p.0)
        .or_else(|| req.extensions().get::<SocketAddr>().copied())
        .or(fallback)
}

async fn handle_request_with_peer<S: KelvaService>(
    state: Arc<HandlerState<S>>,
    mut req: Request<Incoming>,
    peer_addr: Option<SocketAddr>,
) -> std::result::Result<Response<SsrStreamBody>, Infallible> {
    let resolved_peer = extract_peer_addr(&req, peer_addr);
    if let Some(addr) = resolved_peer {
        if req.extensions().get::<SocketAddr>().is_none() {
            req.extensions_mut().insert(addr);
        }
        if req.extensions().get::<PeerAddr>().is_none() {
            req.extensions_mut().insert(PeerAddr(addr));
        }
    }

    let mut resp = if state.middlewares.is_empty() {
        dispatch_core(Arc::clone(&state), req, resolved_peer).await
    } else {
        let inner_state = Arc::clone(&state);
        let next = Next::new(
            Arc::clone(&state.middlewares),
            Arc::new(move |inner_req| {
                let st = Arc::clone(&inner_state);
                Box::pin(async move { dispatch_core(st, inner_req, resolved_peer).await })
            }),
        );
        next.run(req).await
    };

    state.apply_security(&mut resp);
    Ok(resp)
}

async fn dispatch_core<S: KelvaService>(
    state: Arc<HandlerState<S>>,
    mut req: Request<Incoming>,
    fallback_peer: Option<SocketAddr>,
) -> Response<SsrStreamBody> {
    let effective_peer = extract_peer_addr(&req, fallback_peer);
    let is_head = *req.method() == Method::HEAD;

    if matches!(*req.method(), Method::GET | Method::HEAD)
        && let Some(healthz) = &state.healthz_path
        && req.uri().path() == healthz.as_str()
    {
        let mut resp = status_text_response(StatusCode::OK, if is_head { "" } else { "ok" });
        state.apply_security(&mut resp);
        return resp;
    }

    if !state.router.is_empty() {
        let req_accept_encoding = (!is_head && cfg!(feature = "compression")).then(|| {
            let mut headers = HeaderMap::new();
            for val in req.headers().get_all(header::ACCEPT_ENCODING) {
                headers.append(header::ACCEPT_ENCODING, val.clone());
            }
            headers
        });
        match state
            .router
            .try_dispatch(req, effective_peer, &state.runtime)
            .await
        {
            DispatchOutcome::Matched(mut resp) => {
                state.apply_security(&mut resp);
                if is_head {
                    ensure_vary_accept_encoding(resp.headers_mut());
                    resp = resp.map(|_| SsrStreamBody::empty());
                } else {
                    #[cfg(feature = "compression")]
                    if let Some(neg) = &req_accept_encoding {
                        resp = kelva::transport::compress_response(resp, neg).await;
                    }
                    #[cfg(not(feature = "compression"))]
                    let _ = req_accept_encoding;
                }
                return resp;
            }
            DispatchOutcome::Unmatched(unmatched_req) => {
                req = unmatched_req;
            }
        }
    }

    if matches!(*req.method(), Method::GET | Method::HEAD) {
        for (assets, prefix) in [
            (&state.static_assets, Some(state.static_prefix.as_str())),
            (&state.public_assets, None),
        ] {
            if let Some(assets) = assets
                && let Some(mut resp) = assets.serve(prefix, &req).await
            {
                state.apply_security(&mut resp);
                return resp;
            }
        }
    }

    let has_auth = req.headers().contains_key(header::AUTHORIZATION);
    let is_get = *req.method() == Method::GET;
    let cache_key = if (is_get || is_head) && !has_auth && !is_dev_props_request(req.headers()) {
        let key = ResponseCacheKey::from_request(req.uri(), req.headers());
        if let Some(mut resp) = state.response_cache.get(&key, req.headers(), is_head) {
            state.apply_security(&mut resp);
            return resp;
        }
        is_get.then_some(key)
    } else {
        None
    };

    let negotiation_headers = if !is_head && (cache_key.is_some() || cfg!(feature = "compression"))
    {
        let mut headers = HeaderMap::new();
        for val in req.headers().get_all(header::ACCEPT_ENCODING) {
            headers.append(header::ACCEPT_ENCODING, val.clone());
        }
        for val in req.headers().get_all(header::IF_NONE_MATCH) {
            headers.append(header::IF_NONE_MATCH, val.clone());
        }
        if cache_key.is_some() && req.headers().contains_key(header::COOKIE) {
            headers.insert(header::COOKIE, HeaderValue::from_static("1"));
        }
        Some(headers)
    } else {
        None
    };

    let mut scoped_extensions = std::mem::take(req.extensions_mut());
    if let Some(addr) = effective_peer {
        if scoped_extensions.get::<SocketAddr>().is_none() {
            scoped_extensions.insert(addr);
        }
        if scoped_extensions.get::<PeerAddr>().is_none() {
            scoped_extensions.insert(PeerAddr(addr));
        }
        req.extensions_mut().insert(addr);
        req.extensions_mut().insert(PeerAddr(addr));
    }
    let shared_extensions = Arc::new(scoped_extensions);
    req.extensions_mut().insert(Arc::clone(&shared_extensions));

    let app = Arc::clone(&state.app);
    let runtime = Arc::clone(&state.runtime);
    let mut resp = match with_incoming_request_scope_shared(
        effective_peer,
        shared_extensions,
        catch_unwind_future(async move { app.handle(req, runtime).await }),
    )
    .await
    {
        Ok(resp) => resp,
        Err(_) => status_response(StatusCode::INTERNAL_SERVER_ERROR),
    };

    if let Some(default_cc) = &state.default_cache_control
        && resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            == Some(DEFAULT_PUBLIC_CACHE_CONTROL)
    {
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, default_cc.clone());
    }

    state.apply_security(&mut resp);

    if is_head {
        ensure_vary_accept_encoding(resp.headers_mut());
        resp = resp.map(|_| SsrStreamBody::empty());
    } else if let (Some(key), Some(neg)) = (cache_key, &negotiation_headers) {
        match state
            .response_cache
            .try_cache_and_serve(key, resp, neg)
            .await
        {
            CacheServeResult::Handled(cached) => resp = cached,
            CacheServeResult::Passthrough(orig) => {
                #[cfg(feature = "compression")]
                {
                    resp = kelva::transport::compress_response(orig, neg).await;
                }
                #[cfg(not(feature = "compression"))]
                {
                    resp = orig;
                }
            }
        }
    } else {
        #[cfg(feature = "compression")]
        if let Some(neg) = &negotiation_headers {
            resp = kelva::transport::compress_response(resp, neg).await;
        }
    }

    resp
}

#[derive(Debug, Clone)]
pub struct ServerRuntime {
    pub assets: AssetConfig,
    pub handle_codec: Arc<HandleCodec>,
    pub secure_cookie: bool,
}

pub trait KelvaService: Send + Sync + 'static {
    fn default_asset_base(&self) -> &'static str {
        "/_kv/"
    }

    fn default_secure_cookie(&self) -> bool {
        true
    }

    fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
        runtime: Arc<ServerRuntime>,
    ) -> Pin<Box<dyn Future<Output = Response<SsrStreamBody>> + Send>>;
}

pub struct Server<S: KelvaService> {
    app: S,
    router: CustomRouter,
    middlewares: Vec<Arc<dyn Middleware>>,
    addr: SocketAddr,
    host_error: Option<String>,
    port_error: Option<String>,
    assets: AssetConfig,
    default_head: Option<DocumentHead>,
    handle_codec: Option<Arc<HandleCodec>>,
    secure_cookie: bool,
    static_assets: Option<StaticAssets>,
    public_assets: Option<StaticAssets>,
    static_prefix: Option<String>,
    healthz_path: Option<String>,
    security_headers: Option<SecurityHeaders>,
    default_cache_control: Option<HeaderValue>,
    cache_control_error: Option<String>,
    response_cache_config: ResponseCacheConfig,
    max_connections: usize,
    header_read_timeout: Duration,
    keep_alive_timeout: Duration,
    shutdown_grace_period: Duration,
    shutdown_signal: Option<BoxShutdownFuture>,
}

impl<S: KelvaService> fmt::Debug for Server<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("addr", &self.addr)
            .field("router", &self.router)
            .field("middleware_count", &self.middlewares.len())
            .field("assets", &self.assets)
            .field("default_head", &self.default_head)
            .field("handle_codec", &self.handle_codec)
            .field("secure_cookie", &self.secure_cookie)
            .field("static_assets", &self.static_assets)
            .field("public_assets", &self.public_assets)
            .field("static_prefix", &self.static_prefix)
            .field("healthz_path", &self.healthz_path)
            .field("security_headers", &self.security_headers)
            .field("default_cache_control", &self.default_cache_control)
            .field("response_cache_config", &self.response_cache_config)
            .field("max_connections", &self.max_connections)
            .field("header_read_timeout", &self.header_read_timeout)
            .field("keep_alive_timeout", &self.keep_alive_timeout)
            .field("shutdown_grace_period", &self.shutdown_grace_period)
            .finish_non_exhaustive()
    }
}

impl<S: KelvaService> Server<S> {
    pub fn new(app: S) -> Self {
        let (host, host_error) = parse_env_or("HOST", DEFAULT_HOST);
        let (port, port_error) = parse_env_or("PORT", DEFAULT_PORT);
        let addr = SocketAddr::new(host, port);
        let assets = AssetConfig::from_env_or(app.default_asset_base());
        let secure_cookie = app.default_secure_cookie();
        let handle_codec = default_handle_codec();

        Self {
            app,
            router: CustomRouter::default(),
            middlewares: Vec::new(),
            addr,
            host_error,
            port_error,
            assets,
            default_head: None,
            handle_codec,
            secure_cookie,
            static_assets: None,
            public_assets: None,
            static_prefix: None,
            healthz_path: Some(DEFAULT_HEALTHZ_PATH.to_owned()),
            security_headers: Some(SecurityHeaders::default()),
            default_cache_control: None,
            cache_control_error: None,
            response_cache_config: ResponseCacheConfig::default(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            header_read_timeout: Duration::from_secs(DEFAULT_HEADER_READ_TIMEOUT_SECS),
            keep_alive_timeout: Duration::from_secs(DEFAULT_KEEP_ALIVE_TIMEOUT_SECS),
            shutdown_grace_period: Duration::from_secs(DEFAULT_SHUTDOWN_GRACE_SECS),
            shutdown_signal: None,
        }
    }

    #[must_use]
    pub fn route<F, Fut, Res>(
        mut self,
        method: Method,
        pattern: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: Fn(Request<Incoming>, RouteContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Res> + Send + 'static,
        Res: IntoRouteResponse,
    {
        self.router
            .push(method, normalize_leading_slash(pattern.into()), handler);
        self
    }

    #[must_use]
    pub fn middleware<F, Fut, Res>(mut self, middleware: F) -> Self
    where
        F: Fn(Request<Incoming>, Next) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Res> + Send + 'static,
        Res: IntoRouteResponse,
    {
        self.middlewares.push(Arc::new(middleware));
        self
    }

    #[must_use]
    pub fn bind(mut self, addr: impl Into<SocketAddr>) -> Self {
        self.addr = addr.into();
        self.host_error = None;
        self.port_error = None;
        self
    }

    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.addr.set_port(port);
        self.port_error = None;
        self
    }

    #[must_use]
    pub fn static_dir(self, dir: impl Into<PathBuf>) -> Self {
        self.static_assets(StaticAssets::Dir(dir.into()))
    }

    #[must_use]
    pub fn embedded_assets(self, files: &'static [(&'static str, &'static [u8])]) -> Self {
        self.static_assets(StaticAssets::Embedded(files))
    }

    #[must_use]
    pub fn static_assets(mut self, assets: StaticAssets) -> Self {
        self.static_assets = Some(resolve_static_assets(assets));
        self
    }

    #[must_use]
    pub fn public_assets(mut self, assets: StaticAssets) -> Self {
        self.public_assets = Some(resolve_static_assets(assets));
        self
    }

    #[must_use]
    pub fn static_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.static_prefix = Some(normalize_leading_slash(prefix.into()));
        self
    }

    #[must_use]
    pub fn assets(mut self, assets: AssetConfig) -> Self {
        self.assets = assets;
        self
    }

    #[must_use]
    pub fn default_head(mut self, head: DocumentHead) -> Self {
        self.default_head = Some(head);
        self
    }

    #[must_use]
    pub fn security_headers(mut self, headers: SecurityHeaders) -> Self {
        self.security_headers = Some(headers);
        self
    }

    #[must_use]
    pub fn disable_security_headers(mut self) -> Self {
        self.security_headers = None;
        self
    }

    #[must_use]
    pub fn default_cache_control(mut self, cache_control: impl Into<String>) -> Self {
        let raw = cache_control.into();
        match HeaderValue::from_str(&raw) {
            Ok(val) => {
                self.default_cache_control = Some(val);
                self.cache_control_error = None;
            }
            Err(err) => {
                self.default_cache_control = None;
                self.cache_control_error = Some(format!(
                    "invalid default_cache_control header value '{raw}': {err}"
                ));
            }
        }
        self
    }

    #[must_use]
    pub const fn response_cache(mut self, config: ResponseCacheConfig) -> Self {
        self.response_cache_config = config;
        self
    }

    #[must_use]
    pub const fn disable_response_cache(mut self) -> Self {
        self.response_cache_config = ResponseCacheConfig::disabled();
        self
    }

    #[must_use]
    pub fn healthz_path(mut self, path: impl Into<String>) -> Self {
        self.healthz_path = Some(normalize_leading_slash(path.into()));
        self
    }

    #[must_use]
    pub fn disable_healthz(mut self) -> Self {
        self.healthz_path = None;
        self
    }

    #[must_use]
    pub fn keyring(mut self, keyring: Keyring) -> Self {
        self.handle_codec = Some(Arc::new(HandleCodec::new(keyring)));
        self
    }

    #[must_use]
    pub fn handle_codec(mut self, codec: Arc<HandleCodec>) -> Self {
        self.handle_codec = Some(codec);
        self
    }

    #[must_use]
    pub const fn secure_cookie(mut self, secure_cookie: bool) -> Self {
        self.secure_cookie = secure_cookie;
        self
    }

    #[must_use]
    pub const fn max_connections(mut self, max_connections: usize) -> Self {
        self.max_connections = if max_connections == 0 {
            1
        } else {
            max_connections
        };
        self
    }

    #[must_use]
    pub const fn header_read_timeout(mut self, timeout: Duration) -> Self {
        self.header_read_timeout = timeout;
        self
    }

    #[must_use]
    pub const fn keep_alive_timeout(mut self, timeout: Duration) -> Self {
        self.keep_alive_timeout = timeout;
        self
    }

    #[must_use]
    pub const fn shutdown_grace_period(mut self, grace: Duration) -> Self {
        self.shutdown_grace_period = grace;
        self
    }

    #[must_use]
    pub fn with_graceful_shutdown<F>(mut self, signal: F) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.shutdown_signal = Some(Box::pin(signal));
        self
    }

    pub fn into_handler(
        self,
    ) -> Result<impl Fn(Request<Incoming>) -> BoxHandlerFuture + Clone + Send + Sync + 'static>
    {
        let (state, _, _, _, _, _, _) = self.into_state_parts()?;
        Ok(move |req: Request<Incoming>| {
            Box::pin(handle_request_with_peer(Arc::clone(&state), req, None)) as BoxHandlerFuture
        })
    }

    #[allow(clippy::type_complexity)]
    fn into_state_parts(
        self,
    ) -> Result<(
        Arc<HandlerState<S>>,
        SocketAddr,
        usize,
        Duration,
        Duration,
        Duration,
        Option<BoxShutdownFuture>,
    )> {
        if let Some(err) = self.cache_control_error {
            return Err(Error::internal(err));
        }
        let Some(handle_codec) = self.handle_codec else {
            return Err(Error::internal(MISSING_KEY_MSG));
        };
        let manifest = self.static_assets.as_ref().map(|sa| match sa {
            StaticAssets::Dir(dir) => AssetManifest::from_dir(dir),
            StaticAssets::Embedded(files) => AssetManifest::from_embedded(files),
        });
        let mut assets = self.assets;
        if assets.manifest().is_none()
            && let Some(manifest) = manifest
        {
            assets = assets.with_manifest(manifest);
        }
        if let Some(head) = self.default_head {
            assets = assets.with_default_head(head);
        }
        let serve_static =
            !assets.is_external_origin() && env::var(SERVE_STATIC_ENV).as_deref() != Ok("0");
        let static_assets = serve_static
            .then(|| self.static_assets.map(ResolvedStaticAssets::from_static))
            .flatten();
        let public_assets = self.public_assets.map(ResolvedStaticAssets::from_static);
        let static_prefix = self.static_prefix.unwrap_or_else(|| {
            if assets.is_external_origin() || assets.asset_base().is_empty() {
                "/_kv/".to_owned()
            } else {
                assets.asset_base().to_owned()
            }
        });
        let runtime = Arc::new(ServerRuntime {
            assets,
            handle_codec,
            secure_cookie: self.secure_cookie,
        });
        let security_headers = self
            .security_headers
            .map(|headers| headers.compile_with_assets(&runtime.assets));
        let state = Arc::new(HandlerState {
            app: Arc::new(self.app),
            runtime,
            router: self.router,
            middlewares: Arc::from(self.middlewares),
            static_assets,
            public_assets,
            static_prefix,
            healthz_path: self.healthz_path,
            security_headers,
            default_cache_control: self.default_cache_control,
            response_cache: StaticResponseCache::with_config(self.response_cache_config),
        });
        Ok((
            state,
            self.addr,
            self.max_connections,
            self.header_read_timeout,
            self.keep_alive_timeout,
            self.shutdown_grace_period,
            self.shutdown_signal,
        ))
    }

    pub async fn serve(self) -> Result<()> {
        if let Some(err) = self.host_error {
            return Err(Error::internal(err));
        }
        if let Some(err) = self.port_error {
            return Err(Error::internal(err));
        }
        let listener = TcpListener::bind(self.addr).await.map_err(|err| {
            Error::with_source(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to bind {}", self.addr),
                err,
            )
        })?;
        self.serve_with_listener(listener).await
    }

    pub async fn serve_with_listener(self, listener: TcpListener) -> Result<()> {
        let (
            state,
            addr,
            max_connections,
            header_read_timeout,
            keep_alive_timeout,
            shutdown_grace_period,
            custom_shutdown,
        ) = self.into_state_parts()?;
        let local_addr = listener.local_addr().unwrap_or(addr);
        println!("Kelva server listening on http://{local_addr}");

        let conn_sem = Arc::new(Semaphore::new(max_connections));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut shutdown_fut: BoxShutdownFuture =
            custom_shutdown.unwrap_or_else(|| Box::pin(shutdown_signal()));

        loop {
            let permit = tokio::select! {
                () = &mut shutdown_fut => {
                    let _ = shutdown_tx.send(true);
                    break;
                }
                res = Arc::clone(&conn_sem).acquire_owned() => {
                    let Ok(permit) = res else {
                        break;
                    };
                    permit
                }
            };

            let (stream, peer_addr) = tokio::select! {
                () = &mut shutdown_fut => {
                    drop(permit);
                    let _ = shutdown_tx.send(true);
                    break;
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok(pair) => pair,
                        Err(err) => {
                            drop(permit);
                            eprintln!("TCP accept error: {err}");
                            tokio::time::sleep(Duration::from_millis(ACCEPT_ERROR_BACKOFF_MS)).await;
                            continue;
                        }
                    }
                }
            };

            let _ = stream.set_nodelay(true);
            let state = Arc::clone(&state);
            let mut conn_shutdown = shutdown_rx.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let io = TokioIo::new(stream);
                let service = service_fn(move |req| {
                    handle_request_with_peer(Arc::clone(&state), req, Some(peer_addr))
                });
                let mut builder = auto::Builder::new(TokioExecutor::new());
                builder
                    .http1()
                    .timer(TokioTimer::new())
                    .header_read_timeout(header_read_timeout)
                    .keep_alive(true);
                builder.http2().timer(TokioTimer::new());
                if !keep_alive_timeout.is_zero() {
                    let ping_interval = (keep_alive_timeout / 2).max(Duration::from_secs(1));
                    builder
                        .http2()
                        .keep_alive_interval(Some(ping_interval))
                        .keep_alive_timeout(keep_alive_timeout);
                }
                let conn = builder.serve_connection(io, service);
                tokio::pin!(conn);

                tokio::select! {
                    res = &mut conn => {
                        if let Err(err) = res {
                            eprintln!("HTTP connection error: {err}");
                        }
                    }
                    () = async {
                        let _ = conn_shutdown.wait_for(|&shutting_down| shutting_down).await;
                    } => {
                        conn.as_mut().graceful_shutdown();
                        if let Err(err) = conn.await {
                            eprintln!("HTTP connection error during shutdown: {err}");
                        }
                    }
                }
            });
        }

        drop(listener);
        let drain_all = conn_sem.acquire_many(u32::try_from(max_connections).unwrap_or(u32::MAX));
        let _ = tokio::time::timeout(shutdown_grace_period, drain_all).await;
        Ok(())
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let stdin_eof = dev_stdin_eof();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
        () = stdin_eof => {}
    }
}

async fn dev_stdin_eof() {
    if env::var_os(DEV_STDIN_SHUTDOWN_ENV).as_deref() != Some(OsStr::new("1")) {
        std::future::pending::<()>().await;
        return;
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = thread::Builder::new()
        .name("kelva-dev-stdin".to_owned())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 64];
            while matches!(stdin.read(&mut buf), Ok(1..)) {}
            let _ = tx.send(());
        });
    let _ = rx.await;
}

fn parse_env_or<T>(var: &str, default: T) -> (T, Option<String>)
where
    T: std::str::FromStr,
    T::Err: fmt::Display,
{
    match env::var(var) {
        Ok(val) if !val.is_empty() => match val.parse::<T>() {
            Ok(parsed) => (parsed, None),
            Err(err) => (
                default,
                Some(format!("invalid {var} environment variable '{val}': {err}")),
            ),
        },
        _ => (default, None),
    }
}

fn resolve_static_assets(assets: StaticAssets) -> StaticAssets {
    match assets {
        StaticAssets::Dir(dir) => StaticAssets::Dir(resolve_static_dir(dir)),
        StaticAssets::Embedded(files) => StaticAssets::Embedded(files),
    }
}

fn normalize_leading_slash(mut path: String) -> String {
    if !path.is_empty() && !path.starts_with('/') {
        path.insert(0, '/');
    }
    path
}

fn resolve_static_dir(dir: PathBuf) -> PathBuf {
    if dir.is_relative()
        && !dir.exists()
        && let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR")
    {
        let candidate = PathBuf::from(manifest_dir).join(&dir);
        if candidate.exists() {
            return candidate;
        }
    }
    dir
}

fn default_handle_codec() -> Option<Arc<HandleCodec>> {
    if let Ok(val) = env::var(SECRET_KEY_ENV)
        && !val.is_empty()
    {
        return Some(Arc::new(HandleCodec::new(Keyring::new(
            1,
            derive_key_from_env(&val),
        ))));
    }
    fallback_secret_key().map(|key| Arc::new(HandleCodec::new(Keyring::new(1, key))))
}

fn derive_key_from_env(raw: &str) -> [u8; KEY_LEN] {
    if let Some(decoded) = decode_hex_array::<KEY_LEN>(raw) {
        return decoded;
    }
    derive_key(ENV_MASTER_KEY_CTX, raw.as_bytes())
}

#[cfg(debug_assertions)]
#[allow(clippy::unnecessary_wraps)]
fn fallback_secret_key() -> Option<[u8; KEY_LEN]> {
    Some(derive_key(DEV_FALLBACK_KEY_CTX, b"kelva-dev-default-key"))
}

#[cfg(not(debug_assertions))]
const fn fallback_secret_key() -> Option<[u8; KEY_LEN]> {
    None
}
