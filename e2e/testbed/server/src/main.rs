use std::collections::HashMap;
use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kelva::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use kelva::transport::{SsrStreamBody, status_text_response};
use kelva_hyper::Incoming;
use kelva_hyper::prelude::*;
use tokio::sync::Notify;

kelva::app!(App);

const TESTBED_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; worker-src 'self'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'";
const COOKIE_NAME: &str = "kv_vault_cookie";
const COOKIE_SCHEMA_ID: u16 = schema_id("TestbedEncryptedCookie");
const DEFAULT_TTL_SECS: i64 = 300;

#[derive(Debug, Clone)]
enum GateStatus {
    Pending,
    Released,
    Failed(String),
}

#[derive(Debug)]
struct GateEntry {
    status: Mutex<GateStatus>,
    notify: Notify,
}

impl GateEntry {
    fn new() -> Self {
        Self {
            status: Mutex::new(GateStatus::Pending),
            notify: Notify::new(),
        }
    }

    fn status(&self) -> GateStatus {
        self.status.lock().map_or_else(
            |_| GateStatus::Failed("gate lock poisoned".to_owned()),
            |g| g.clone(),
        )
    }
}

#[derive(Debug, Default)]
struct GateRegistry {
    gates: Mutex<HashMap<String, Arc<GateEntry>>>,
}

impl GateRegistry {
    fn get_or_create(&self, name: &str) -> Arc<GateEntry> {
        let mut map = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            map.entry(name.to_owned())
                .or_insert_with(|| Arc::new(GateEntry::new())),
        )
    }

    async fn wait(&self, name: &str) -> Result<()> {
        let entry = self.get_or_create(name);
        loop {
            let notified = entry.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match entry.status() {
                GateStatus::Pending => {}
                GateStatus::Released => return Ok(()),
                GateStatus::Failed(reason) => return Err(Error::internal(reason)),
            }
            notified.await;
        }
    }

    fn release(&self, name: &str) {
        let entry = self.get_or_create(name);
        if let Ok(mut status) = entry.status.lock() {
            *status = GateStatus::Released;
        }
        entry.notify.notify_waiters();
    }

    fn fail(&self, name: &str, reason: String) {
        let entry = self.get_or_create(name);
        if let Ok(mut status) = entry.status.lock() {
            *status = GateStatus::Failed(reason);
        }
        entry.notify.notify_waiters();
    }

    fn reset(&self, name: Option<&str>) {
        let mut map = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match name {
            Some(key) => {
                map.remove(key);
            }
            None => {
                map.clear();
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SessionToken {
    user_id: u64,
    role: String,
}

impl HandlePayload for SessionToken {
    const SCHEMA_ID: u16 = schema_id("SessionToken");

    fn encode_handle(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(8 + self.role.len());
        buf.extend_from_slice(&self.user_id.to_le_bytes());
        buf.extend_from_slice(self.role.as_bytes());
        buf
    }

    fn decode_handle(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        let user_id = u64::from_le_bytes(bytes[..8].try_into().ok()?);
        let role = std::str::from_utf8(&bytes[8..]).ok()?.to_owned();
        Some(Self { user_id, role })
    }
}

#[derive(Debug, Clone)]
struct VaultSecret {
    counter: i32,
    note: String,
}

impl VaultPayload for VaultSecret {
    const SCHEMA_ID: u16 = schema_id("VaultSecret");
}

#[derive(Debug, Default)]
struct App {
    gates: Arc<GateRegistry>,
    vault: Vault<VaultSecret>,
    req_counter: AtomicU64,
}

fn query_param<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

fn slot_gate_name(query: Option<&str>, slot_default: &str, specific_key: &str) -> Option<String> {
    if let Some(specific) = query_param(query, specific_key)
        && !specific.is_empty()
    {
        return Some(specific.to_owned());
    }
    let gate_list = query_param(query, "gate")?;
    for item in gate_list.split(',') {
        if item == slot_default || item == "all" {
            return Some(slot_default.to_owned());
        }
    }
    None
}

fn slot_delay_ms(query: Option<&str>, specific_key: &str) -> u64 {
    query_param(query, specific_key)
        .or_else(|| query_param(query, "delay_ms"))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let (chunks, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn extract_cookie<'a>(headers: &'a kelva::http::HeaderMap, name: &str) -> Option<&'a str> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k == name
            {
                return Some(v);
            }
        }
    }
    None
}

fn open_cookie_value(
    headers: &kelva::http::HeaderMap,
    codec: &kelva::HandleCodec,
    actor_hash: &[u8; 32],
) -> Result<Option<String>> {
    let Some(hex_val) = extract_cookie(headers, COOKIE_NAME) else {
        return Ok(None);
    };
    let bytes =
        decode_hex(hex_val).ok_or_else(|| Error::unauthorized("invalid cookie encoding"))?;
    let opened = codec
        .open_stateless(&bytes, COOKIE_SCHEMA_ID, kelva::now_unix(), actor_hash)
        .map_err(|_| Error::unauthorized("tampered or expired cookie"))?;
    let text = String::from_utf8(opened.plaintext)
        .map_err(|_| Error::unauthorized("invalid cookie payload"))?;
    Ok(Some(text))
}

#[allow(clippy::needless_pass_by_value, clippy::unused_self)]
impl App {
    #[kelva::action]
    fn submit_note(name: String, message: String) -> String {
        format!("saved:{name}:{message}")
    }

    #[kelva::action]
    fn verify_session(
        &self,
        req: &RequestContext,
        token: ServerHandle<SessionToken>,
    ) -> Result<String> {
        let session = req.open(&token)?;
        Ok(format!("user:{}:{}", session.user_id, session.role))
    }

    #[kelva::action]
    fn read_vault(&self, req: &RequestContext, token: ServerHandle<VaultSecret>) -> Result<String> {
        req.with_vault(&self.vault, &token, |entry| {
            format!("{}:{}", entry.note, entry.counter)
        })
    }

    #[kelva::action]
    fn increment_vault(
        &self,
        req: &RequestContext,
        token: ServerHandle<VaultSecret>,
    ) -> Result<i32> {
        req.with_vault_mut(&self.vault, &token, |entry| {
            entry.counter = entry.counter.saturating_add(1);
            entry.counter
        })
    }

    #[kelva::action]
    fn set_encrypted_cookie(&self, req: &mut RequestContext, value: String) -> Result<String> {
        let actor_hash = req.actor_hash();
        let expires = kelva::now_unix().saturating_add(DEFAULT_TTL_SECS);
        let sealed = req
            .handle_codec()
            .seal_stateless(COOKIE_SCHEMA_ID, 0, expires, &actor_hash, value.as_bytes())
            .map_err(|_| Error::internal("failed to seal encrypted cookie"))?;
        let hex = encode_hex(&sealed);
        let cookie = format!("{COOKIE_NAME}={hex}; Path=/; HttpOnly; SameSite=Lax");
        req.set_cookie(cookie)?;
        Ok(format!("cookie:{value}"))
    }

    #[kelva::action]
    fn read_encrypted_cookie(&self, req: &RequestContext) -> Result<String> {
        let actor_hash = req.actor_hash();
        match open_cookie_value(req.headers(), req.handle_codec(), &actor_hash)? {
            Some(val) => Ok(format!("cookie:{val}")),
            None => Ok("cookie:empty".to_owned()),
        }
    }
}

#[allow(clippy::unused_async_trait_impl)]
impl Routes for App {
    async fn landing(&self, _ctx: &mut PageContext<'_>) -> Result<LandingProps> {
        Ok(LandingProps {
            initial_count: 0,
            headline: "Kelva Reference Testbed".to_owned(),
        })
    }

    async fn stream(&self, _ctx: &mut PageContext<'_>) -> Result<StreamShellProps> {
        let id = self.req_counter.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(StreamShellProps {
            request_id: format!("req-{id}"),
        })
    }

    async fn slot_a(&self, ctx: &mut PageContext<'_>) -> Result<SlotAProps> {
        let delay = slot_delay_ms(ctx.query(), "delay_a_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx.query(), "slot-a", "gate_a") {
            self.gates.wait(&gate).await?;
        }
        Ok(SlotAProps {
            label: "slot-a-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn slot_b(&self, ctx: &mut PageContext<'_>) -> Result<SlotBProps> {
        let delay = slot_delay_ms(ctx.query(), "delay_b_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx.query(), "slot-b", "gate_b") {
            self.gates.wait(&gate).await?;
        }
        Ok(SlotBProps {
            label: "slot-b-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn nested_slot(&self, ctx: &mut PageContext<'_>) -> Result<NestedSlotProps> {
        let delay = slot_delay_ms(ctx.query(), "delay_nested_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx.query(), "nested-slot", "gate_nested") {
            self.gates.wait(&gate).await?;
        }
        Ok(NestedSlotProps {
            detail: "nested-slot-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn reactive(&self, _ctx: &mut PageContext<'_>) -> Result<ReactiveProps> {
        Ok(ReactiveProps {
            initial_count: 1,
            initial_title: "Kelva".to_owned(),
        })
    }

    async fn actions(&self, ctx: &mut PageContext<'_>) -> Result<ActionsProps> {
        let ttl = query_param(ctx.query(), "ttl")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(DEFAULT_TTL_SECS);
        let session = ctx.seal_with_ttl(
            &SessionToken {
                user_id: 42,
                role: "tester".to_owned(),
            },
            ttl,
        )?;
        let vault_token = ctx.mint_vault_with(
            &self.vault,
            VaultSecret {
                counter: 1,
                note: "vault-secret".to_owned(),
            },
            ttl,
        )?;

        let actor_hash = ctx.actor_hash();
        let initial_cookie_state = if let Some(codec) = ctx.ssr().handle_codec().cloned() {
            match open_cookie_value(ctx.headers(), &codec, &actor_hash) {
                Ok(Some(v)) => format!("cookie:{v}"),
                Ok(None) => "cookie:empty".to_owned(),
                Err(_) => "cookie:tampered".to_owned(),
            }
        } else {
            "cookie:empty".to_owned()
        };

        Ok(ActionsProps {
            session: session.cast(),
            vault_token: vault_token.cast(),
            ttl_seconds: ttl as f64,
            initial_cookie_state,
        })
    }
}

#[derive(Debug)]
struct TestbedService {
    app: Arc<App>,
}

fn json_ok(body: String) -> Response<SsrStreamBody> {
    let mut resp = status_text_response(StatusCode::OK, body);
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

impl KelvaService for TestbedService {
    fn default_asset_base(&self) -> &'static str {
        self.app.default_asset_base()
    }

    fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
        runtime: Arc<ServerRuntime>,
    ) -> Pin<Box<dyn Future<Output = Response<SsrStreamBody>> + Send>> {
        let path = req.uri().path().to_owned();
        if *req.method() == Method::POST && path.starts_with("/__ctl/") {
            let gates = Arc::clone(&self.app.gates);
            return Box::pin(async move {
                if let Some(gate) = path.strip_prefix("/__ctl/release/")
                    && !gate.is_empty()
                {
                    gates.release(gate);
                    return json_ok(format!(r#"{{"gate":"{gate}","status":"released"}}"#));
                }
                if let Some(gate) = path.strip_prefix("/__ctl/fail/")
                    && !gate.is_empty()
                {
                    gates.fail(gate, format!("gate '{gate}' failed by /__ctl"));
                    return json_ok(format!(r#"{{"gate":"{gate}","status":"failed"}}"#));
                }
                if path == "/__ctl/reset" {
                    gates.reset(None);
                    return json_ok(r#"{"status":"reset"}"#.to_owned());
                }
                if let Some(gate) = path.strip_prefix("/__ctl/reset/")
                    && !gate.is_empty()
                {
                    gates.reset(Some(gate));
                    return json_ok(format!(r#"{{"gate":"{gate}","status":"reset"}}"#));
                }
                status_text_response(StatusCode::NOT_FOUND, "unknown control endpoint")
            });
        }

        Arc::clone(&self.app).handle(req, runtime)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let head = DocumentHead::default()
        .with_lang("en")
        .with_meta("theme-color", "#047857");

    let security = SecurityHeaders::default().with_csp(TESTBED_CSP);

    let service = TestbedService {
        app: Arc::new(App::default()),
    };

    Server::new(service)
        .static_assets(static_assets!("../web/dist"))
        .public_assets(static_assets!("../web/public"))
        .default_head(head)
        .security_headers(security)
        .default_cache_control("public, max-age=0, must-revalidate")
        .serve()
        .await
}
