mod extra_actions;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kelva::http::{HeaderValue, Method, Response, StatusCode, header};
use kelva::transport::{SsrStreamBody, status_text_response};
use kelva_hyper::prelude::*;
use tokio::sync::Notify;

kelva::app!(App);

const TESTBED_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; worker-src 'self'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'";
const COOKIE_NAME: &str = "kv_vault_cookie";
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

#[derive(Debug, Clone, HandlePayload)]
struct SessionToken {
    user_id: u64,
    role: String,
}

#[derive(Debug, Clone, VaultPayload)]
struct VaultSecret {
    counter: i32,
    note: String,
}

#[derive(Debug, Clone, HandlePayload)]
struct TestbedEncryptedCookie {
    value: String,
}

#[derive(Debug)]
struct App {
    gates: Arc<GateRegistry>,
    vault: Vault<VaultSecret>,
    req_counter: AtomicU64,
    server_note: Mutex<String>,
    server_count: AtomicU32,
}

impl App {
    fn with_gates(gates: Arc<GateRegistry>) -> Self {
        Self {
            gates,
            vault: Vault::default(),
            req_counter: AtomicU64::new(0),
            server_note: Mutex::new("initial-note".to_owned()),
            server_count: AtomicU32::new(0),
        }
    }
}

fn slot_gate_name(ctx: &PageContext<'_>, slot_default: &str, specific_key: &str) -> Option<String> {
    if let Some(specific) = ctx.query_param(specific_key)
        && !specific.is_empty()
    {
        return Some(specific.into_owned());
    }
    let gate_list = ctx.query_param("gate")?;
    for item in gate_list.split(',') {
        if item == slot_default || item == "all" {
            return Some(slot_default.to_owned());
        }
    }
    None
}

fn slot_delay_ms(ctx: &PageContext<'_>, specific_key: &str) -> u64 {
    ctx.query_param(specific_key)
        .or_else(|| ctx.query_param("delay_ms"))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

#[allow(clippy::needless_pass_by_value, clippy::unused_self)]
impl App {
    #[kelva::action]
    fn submit_note(name: String, message: String) -> String {
        format!("saved:{name}:{message}")
    }

    #[kelva::action]
    fn update_server_note(
        &self,
        req: &mut RequestContext,
        note: String,
        step: u32,
    ) -> Result<String> {
        if note.trim().is_empty() {
            return Err(Error::bad_request("note cannot be empty"));
        }
        let mut guard = self
            .server_note
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone_from(&note);
        drop(guard);
        let next = self
            .server_count
            .fetch_add(step, Ordering::Relaxed)
            .saturating_add(step);
        req.revalidate();
        Ok(format!("updated:{note}:{next}"))
    }

    #[kelva::action]
    fn reset_server_note(&self, req: &mut RequestContext) -> Result<()> {
        if req.headers().contains_key("x-fail-reset") {
            return Err(Error::bad_request("reset rejected"));
        }
        let mut guard = self
            .server_note
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        "reset-note".clone_into(&mut guard);
        drop(guard);
        self.server_count.store(0, Ordering::Relaxed);
        req.revalidate();
        Ok(())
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
        req.seal_cookie(
            COOKIE_NAME,
            &TestbedEncryptedCookie {
                value: value.clone(),
            },
            DEFAULT_TTL_SECS,
        )?;
        Ok(format!("cookie:{value}"))
    }

    #[kelva::action]
    fn read_encrypted_cookie(&self, req: &RequestContext) -> Result<String> {
        match req.open_cookie::<TestbedEncryptedCookie>(COOKIE_NAME)? {
            Some(cookie) => Ok(format!("cookie:{}", cookie.value)),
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
        let delay = slot_delay_ms(ctx, "delay_a_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx, "slot-a", "gate_a") {
            self.gates.wait(&gate).await?;
        }
        Ok(SlotAProps {
            label: "slot-a-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn slot_b(&self, ctx: &mut PageContext<'_>) -> Result<SlotBProps> {
        let delay = slot_delay_ms(ctx, "delay_b_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx, "slot-b", "gate_b") {
            self.gates.wait(&gate).await?;
        }
        Ok(SlotBProps {
            label: "slot-b-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn nested_slot(&self, ctx: &mut PageContext<'_>) -> Result<NestedSlotProps> {
        let delay = slot_delay_ms(ctx, "delay_nested_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = slot_gate_name(ctx, "nested-slot", "gate_nested") {
            self.gates.wait(&gate).await?;
        }
        Ok(NestedSlotProps {
            detail: "nested-slot-ready".to_owned(),
            initial_clicks: 0,
        })
    }

    async fn param_slot(
        &self,
        args: ParamSlotArgs,
        ctx: &mut PageContext<'_>,
    ) -> Result<ParamSlotLoadedProps> {
        let delay = slot_delay_ms(ctx, "delay_param_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = ctx.query_param("gate_param").filter(|g| !g.is_empty()) {
            self.gates.wait(&gate).await?;
        }
        let mult = args.multiplier as i32;
        Ok(ParamSlotLoadedProps {
            resolved_summary: format!("loaded:{}:x{mult}", args.topic),
            initial_clicks: mult,
        })
    }

    async fn workspace_async_banner(
        &self,
        ctx: &mut PageContext<'_>,
    ) -> Result<WorkspaceBannerProps> {
        let delay = slot_delay_ms(ctx, "delay_ws_banner_ms");
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(gate) = ctx.query_param("gate_ws_banner").filter(|g| !g.is_empty()) {
            self.gates.wait(&gate).await?;
        }
        Ok(WorkspaceBannerProps {
            badge: "workspace-layout-async-ready".to_owned(),
            initial_pings: 1,
        })
    }

    async fn reactive(&self, _ctx: &mut PageContext<'_>) -> Result<ReactiveProps> {
        Ok(ReactiveProps {
            initial_count: 1,
            initial_title: "Kelva".to_owned(),
        })
    }

    async fn actions(&self, ctx: &mut PageContext<'_>) -> Result<ActionsProps> {
        let ttl = ctx
            .query_param("ttl")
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

        let initial_cookie_state = match ctx.open_cookie::<TestbedEncryptedCookie>(COOKIE_NAME) {
            Ok(Some(cookie)) => format!("cookie:{}", cookie.value),
            Ok(None) => "cookie:empty".to_owned(),
            Err(_) => "cookie:tampered".to_owned(),
        };

        let server_note = self
            .server_note
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let server_count = self.server_count.load(Ordering::Relaxed) as i32;

        Ok(ActionsProps {
            session,
            vault_token,
            ttl_seconds: ttl as f64,
            initial_cookie_state,
            server_note,
            server_count,
        })
    }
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

#[tokio::main]
async fn main() -> Result<()> {
    let head = DocumentHead::default()
        .with_lang("en")
        .with_meta("theme-color", "#047857");

    let security = SecurityHeaders::default().with_csp(TESTBED_CSP);

    let gates = Arc::new(GateRegistry::default());
    let app = App::with_gates(Arc::clone(&gates));

    let release_gates = Arc::clone(&gates);
    let fail_gates = Arc::clone(&gates);
    let reset_all_gates = Arc::clone(&gates);
    let reset_one_gates = Arc::clone(&gates);

    Server::new(app)
        .route(Method::POST, "/__ctl/release/:gate", move |_req, ctx| {
            let gates = Arc::clone(&release_gates);
            async move {
                let Some(gate) = ctx.param("gate").filter(|g| !g.is_empty()) else {
                    return status_text_response(StatusCode::NOT_FOUND, "unknown control endpoint");
                };
                gates.release(gate);
                json_ok(format!(r#"{{"gate":"{gate}","status":"released"}}"#))
            }
        })
        .route(Method::POST, "/__ctl/fail/:gate", move |_req, ctx| {
            let gates = Arc::clone(&fail_gates);
            async move {
                let Some(gate) = ctx.param("gate").filter(|g| !g.is_empty()) else {
                    return status_text_response(StatusCode::NOT_FOUND, "unknown control endpoint");
                };
                gates.fail(gate, format!("gate '{gate}' failed by /__ctl"));
                json_ok(format!(r#"{{"gate":"{gate}","status":"failed"}}"#))
            }
        })
        .route(Method::POST, "/__ctl/reset", move |_req, _ctx| {
            let gates = Arc::clone(&reset_all_gates);
            async move {
                gates.reset(None);
                json_ok(r#"{"status":"reset"}"#.to_owned())
            }
        })
        .route(Method::POST, "/__ctl/reset/:gate", move |_req, ctx| {
            let gates = Arc::clone(&reset_one_gates);
            async move {
                let Some(gate) = ctx.param("gate").filter(|g| !g.is_empty()) else {
                    return status_text_response(StatusCode::NOT_FOUND, "unknown control endpoint");
                };
                gates.reset(Some(gate));
                json_ok(format!(r#"{{"gate":"{gate}","status":"reset"}}"#))
            }
        })
        .static_assets(static_assets!("../web/dist"))
        .public_assets(static_assets!("../web/public"))
        .default_head(head)
        .security_headers(security)
        .default_cache_control("public, max-age=0, must-revalidate")
        .serve()
        .await
}
