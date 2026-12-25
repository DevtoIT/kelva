use std::convert::Infallible;
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::future::Future;
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread;
use std::time::Duration;

use http::header::{self, HeaderName};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use kelva::transport::{
    AssetManifest, CacheServeResult, DEFAULT_PUBLIC_CACHE_CONTROL, ResponseCacheKey,
    SecurityHeaders, SsrStreamBody, StaticDir, StaticResponseCache, ensure_vary_accept_encoding,
    is_dev_props_request, serve_embedded_root_with_headers, serve_embedded_with_headers,
    status_response, status_text_response,
};
use kelva::{AssetConfig, DocumentHead, Error, Result};
use kelva_kbp::{HandleCodec, KEY_LEN, Keyring, decode_hex_array, derive_key};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};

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

struct HandlerState<S> {
    app: Arc<S>,
    runtime: Arc<ServerRuntime>,
    static_assets: Option<ResolvedStaticAssets>,
    public_assets: Option<ResolvedStaticAssets>,
    static_prefix: String,
    healthz_path: Option<String>,
    security_headers: Vec<(HeaderName, HeaderValue)>,
    default_cache_control: Option<HeaderValue>,
    response_cache: StaticResponseCache,
}

fn apply_security_headers(headers: &mut HeaderMap, entries: &[(HeaderName, HeaderValue)]) {
    for (name, val) in entries {
        if !headers.contains_key(name) {
            headers.insert(name.clone(), val.clone());
        }
    }
}

async fn handle_request<S: KelvaService>(
    state: Arc<HandlerState<S>>,
    req: Request<Incoming>,
) -> std::result::Result<Response<SsrStreamBody>, Infallible> {
    let is_head = *req.method() == Method::HEAD;

    if matches!(*req.method(), Method::GET | Method::HEAD) {
        if let Some(healthz) = &state.healthz_path
            && req.uri().path() == healthz.as_str()
        {
            let body = if is_head { "" } else { "ok" };
            return Ok(status_text_response(StatusCode::OK, body));
        }
        if let Some(assets) = &state.static_assets {
            let resp = match assets {
                ResolvedStaticAssets::Dir(dir) => {
                    dir.serve_async_with_headers(
                        &state.static_prefix,
                        req.method(),
                        req.uri().path(),
                        req.headers(),
                    )
                    .await
                }
                ResolvedStaticAssets::Embedded(files) => serve_embedded_with_headers(
                    &state.static_prefix,
                    files,
                    req.method(),
                    req.uri().path(),
                    req.headers(),
                ),
            };
            if let Some(mut resp) = resp {
                apply_security_headers(resp.headers_mut(), &state.security_headers);
                return Ok(resp);
            }
        }
        if let Some(public_assets) = &state.public_assets {
            let resp = match public_assets {
                ResolvedStaticAssets::Dir(dir) => {
                    dir.serve_root_async_with_headers(req.method(), req.uri().path(), req.headers())
                        .await
                }
                ResolvedStaticAssets::Embedded(files) => serve_embedded_root_with_headers(
                    files,
                    req.method(),
                    req.uri().path(),
                    req.headers(),
                ),
            };
            if let Some(mut resp) = resp {
                apply_security_headers(resp.headers_mut(), &state.security_headers);
                return Ok(resp);
            }
        }
    }

    let has_auth = req.headers().contains_key(header::AUTHORIZATION);
    let is_get = *req.method() == Method::GET;
    let cache_key = if (is_get || is_head) && !has_auth && !is_dev_props_request(req.headers()) {
        let key = ResponseCacheKey::from_request(req.uri(), req.headers());
        if let Some(resp) = state.response_cache.get(&key, req.headers(), is_head) {
            return Ok(resp);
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

    let fut = Arc::clone(&state.app).handle(req, Arc::clone(&state.runtime));
    let mut resp = match CatchUnwindFuture::new(fut).await {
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

    apply_security_headers(resp.headers_mut(), &state.security_headers);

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

    Ok(resp)
}

#[derive(Debug, Clone)]
pub struct ServerRuntime {
    pub assets: AssetConfig,
    pub handle_codec: Arc<HandleCodec>,
}

pub trait KelvaService: Send + Sync + 'static {
    fn default_asset_base(&self) -> &'static str {
        "/_kv/"
    }

    fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
        runtime: Arc<ServerRuntime>,
    ) -> Pin<Box<dyn Future<Output = Response<SsrStreamBody>> + Send>>;
}

pub struct Server<S: KelvaService> {
    app: S,
    addr: SocketAddr,
    host_error: Option<String>,
    port_error: Option<String>,
    assets: AssetConfig,
    default_head: Option<DocumentHead>,
    handle_codec: Option<Arc<HandleCodec>>,
    static_assets: Option<StaticAssets>,
    public_assets: Option<StaticAssets>,
    static_prefix: Option<String>,
    healthz_path: Option<String>,
    security_headers: Option<SecurityHeaders>,
    default_cache_control: Option<HeaderValue>,
    cache_control_error: Option<String>,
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
            .field("assets", &self.assets)
            .field("default_head", &self.default_head)
            .field("handle_codec", &self.handle_codec)
            .field("static_assets", &self.static_assets)
            .field("public_assets", &self.public_assets)
            .field("static_prefix", &self.static_prefix)
            .field("healthz_path", &self.healthz_path)
            .field("security_headers", &self.security_headers)
            .field("default_cache_control", &self.default_cache_control)
            .field("max_connections", &self.max_connections)
            .field("header_read_timeout", &self.header_read_timeout)
            .field("keep_alive_timeout", &self.keep_alive_timeout)
            .field("shutdown_grace_period", &self.shutdown_grace_period)
            .finish_non_exhaustive()
    }
}

impl<S: KelvaService> Server<S> {
    pub fn new(app: S) -> Self {
        let (host, host_error) = match env::var("HOST") {
            Ok(val) if !val.is_empty() => match val.parse::<IpAddr>() {
                Ok(ip) => (ip, None),
                Err(err) => (
                    DEFAULT_HOST,
                    Some(format!("invalid HOST environment variable '{val}': {err}")),
                ),
            },
            _ => (DEFAULT_HOST, None),
        };
        let (port, port_error) = match env::var("PORT") {
            Ok(val) if !val.is_empty() => match val.parse::<u16>() {
                Ok(p) => (p, None),
                Err(err) => (
                    DEFAULT_PORT,
                    Some(format!("invalid PORT environment variable '{val}': {err}")),
                ),
            },
            _ => (DEFAULT_PORT, None),
        };
        let addr = SocketAddr::new(host, port);
        let assets = AssetConfig::from_env_or(app.default_asset_base());
        let handle_codec = default_handle_codec();

        Self {
            app,
            addr,
            host_error,
            port_error,
            assets,
            default_head: None,
            handle_codec,
            static_assets: None,
            public_assets: None,
            static_prefix: None,
            healthz_path: Some(DEFAULT_HEALTHZ_PATH.to_owned()),
            security_headers: Some(SecurityHeaders::default()),
            default_cache_control: None,
            cache_control_error: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            header_read_timeout: Duration::from_secs(DEFAULT_HEADER_READ_TIMEOUT_SECS),
            keep_alive_timeout: Duration::from_secs(DEFAULT_KEEP_ALIVE_TIMEOUT_SECS),
            shutdown_grace_period: Duration::from_secs(DEFAULT_SHUTDOWN_GRACE_SECS),
            shutdown_signal: None,
        }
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
        self.static_assets = Some(match assets {
            StaticAssets::Dir(dir) => StaticAssets::Dir(resolve_static_dir(dir)),
            StaticAssets::Embedded(files) => StaticAssets::Embedded(files),
        });
        self
    }

    #[must_use]
    pub fn public_assets(mut self, assets: StaticAssets) -> Self {
        self.public_assets = Some(match assets {
            StaticAssets::Dir(dir) => StaticAssets::Dir(resolve_static_dir(dir)),
            StaticAssets::Embedded(files) => StaticAssets::Embedded(files),
        });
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
        if let Some(err) = self.cache_control_error {
            return Err(Error::internal(err));
        }
        let Some(handle_codec) = self.handle_codec else {
            return Err(Error::internal(MISSING_KEY_MSG));
        };
        let state = Self::build_handler_state(
            self.app,
            self.assets,
            self.default_head,
            handle_codec,
            self.static_assets,
            self.public_assets,
            self.static_prefix,
            self.healthz_path,
            self.security_headers,
            self.default_cache_control,
        );
        Ok(move |req: Request<Incoming>| {
            Box::pin(handle_request(Arc::clone(&state), req)) as BoxHandlerFuture
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_handler_state(
        app: S,
        assets: AssetConfig,
        default_head: Option<DocumentHead>,
        handle_codec: Arc<HandleCodec>,
        static_assets: Option<StaticAssets>,
        public_assets: Option<StaticAssets>,
        static_prefix: Option<String>,
        healthz_path: Option<String>,
        security_headers: Option<SecurityHeaders>,
        default_cache_control: Option<HeaderValue>,
    ) -> Arc<HandlerState<S>> {
        let app = Arc::new(app);
        let manifest = static_assets.as_ref().map(|sa| match sa {
            StaticAssets::Dir(dir) => AssetManifest::from_dir(dir),
            StaticAssets::Embedded(files) => AssetManifest::from_embedded(files),
        });
        let assets = if assets.manifest().is_none()
            && let Some(manifest) = manifest
        {
            assets.with_manifest(manifest)
        } else {
            assets
        };
        let assets = if let Some(head) = default_head {
            assets.with_default_head(head)
        } else {
            assets
        };
        let serve_static =
            !assets.is_external_origin() && env::var(SERVE_STATIC_ENV).as_deref() != Ok("0");
        let static_assets = if serve_static {
            static_assets.map(|assets| match assets {
                StaticAssets::Dir(dir) => ResolvedStaticAssets::Dir(StaticDir::new(dir)),
                StaticAssets::Embedded(files) => ResolvedStaticAssets::Embedded(files),
            })
        } else {
            None
        };
        let public_assets = public_assets.map(|assets| match assets {
            StaticAssets::Dir(dir) => ResolvedStaticAssets::Dir(StaticDir::new(dir)),
            StaticAssets::Embedded(files) => ResolvedStaticAssets::Embedded(files),
        });
        let static_prefix = static_prefix.unwrap_or_else(|| {
            if assets.is_external_origin() || assets.asset_base().is_empty() {
                "/_kv/".to_owned()
            } else {
                assets.asset_base().to_owned()
            }
        });
        let runtime = Arc::new(ServerRuntime {
            assets,
            handle_codec,
        });
        let security_headers = security_headers
            .map_or_default(|headers| headers.compiled_entries_with_assets(&runtime.assets));
        Arc::new(HandlerState {
            app,
            runtime,
            static_assets,
            public_assets,
            static_prefix,
            healthz_path,
            security_headers,
            default_cache_control,
            response_cache: StaticResponseCache::default(),
        })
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
        if let Some(err) = self.cache_control_error {
            return Err(Error::internal(err));
        }
        let Some(handle_codec) = self.handle_codec else {
            return Err(Error::internal(MISSING_KEY_MSG));
        };
        let max_connections = self.max_connections;
        let header_read_timeout = self.header_read_timeout;
        let keep_alive_timeout = self.keep_alive_timeout;
        let shutdown_grace_period = self.shutdown_grace_period;
        let custom_shutdown = self.shutdown_signal;
        let state = Self::build_handler_state(
            self.app,
            self.assets,
            self.default_head,
            handle_codec,
            self.static_assets,
            self.public_assets,
            self.static_prefix,
            self.healthz_path,
            self.security_headers,
            self.default_cache_control,
        );
        let local_addr = listener.local_addr().unwrap_or(self.addr);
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

            let stream = tokio::select! {
                () = &mut shutdown_fut => {
                    drop(permit);
                    let _ = shutdown_tx.send(true);
                    break;
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _peer)) => stream,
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
                let service = service_fn(move |req| handle_request(Arc::clone(&state), req));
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

struct CatchUnwindFuture<F> {
    fut: F,
}

impl<F> CatchUnwindFuture<F> {
    const fn new(fut: F) -> Self {
        Self { fut }
    }
}

impl<F: Future + Unpin> Future for CatchUnwindFuture<F> {
    type Output = std::result::Result<F::Output, Box<dyn std::any::Any + Send>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let fut = &mut self.get_mut().fut;
        match catch_unwind(AssertUnwindSafe(|| Pin::new(fut).poll(cx))) {
            Ok(Poll::Ready(out)) => Poll::Ready(Ok(out)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(payload) => Poll::Ready(Err(payload)),
        }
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
