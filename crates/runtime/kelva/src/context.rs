use std::borrow::Cow;
use std::future::Future;
use std::mem;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};

use http::{Extensions, HeaderMap, HeaderValue, Uri, header};
use kelva_kbp::{HANDLE_FLAG_BIND_USER_ID, HandleCodec, HandleMode, ServerHandle, user_actor_hash};

use crate::error::{Error, Result};
use crate::handle::{DEFAULT_HANDLE_TTL_SECS, HandlePayload, SealedHandle, VaultPayload, now_unix};
use crate::ssr::{SsrContext, SsrHandleError};
use crate::transport::cookie::{Cookie, open_cookie_token, parse_cookie, seal_cookie_token};
use crate::vault::Vault;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeerAddr(pub SocketAddr);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcMutationEffect {
    Redirect(String),
    Revalidate,
    RevalidatePath(String),
}

#[derive(Debug, Clone)]
pub struct RequestMeta {
    pub headers: HeaderMap,
    pub uri: Uri,
    pub peer_addr: Option<SocketAddr>,
    pub params: Arc<[(&'static str, String)]>,
    extensions: Arc<Extensions>,
}

impl Default for RequestMeta {
    fn default() -> Self {
        Self::new(HeaderMap::default(), Uri::default())
    }
}

impl RequestMeta {
    pub fn new(headers: HeaderMap, uri: Uri) -> Self {
        Self {
            headers,
            uri,
            peer_addr: None,
            params: empty_params_arc(),
            extensions: empty_extensions_arc(),
        }
    }

    #[must_use]
    pub const fn with_peer_addr(mut self, peer_addr: Option<SocketAddr>) -> Self {
        self.peer_addr = peer_addr;
        self
    }

    #[must_use]
    pub fn with_params(mut self, params: Arc<[(&'static str, String)]>) -> Self {
        self.params = params;
        self
    }

    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    #[must_use]
    pub fn with_extensions(mut self, extensions: Arc<Extensions>) -> Self {
        self.extensions = extensions;
        self
    }
}

fn empty_params_arc() -> Arc<[(&'static str, String)]> {
    static EMPTY: OnceLock<Arc<[(&'static str, String)]>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from([])))
}

fn empty_extensions_arc() -> Arc<Extensions> {
    static EMPTY: OnceLock<Arc<Extensions>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Extensions::new())))
}

fn resolve_peer(peer_addr: Option<SocketAddr>, ext: &Extensions) -> Option<SocketAddr> {
    peer_addr
        .or_else(|| ext.get::<PeerAddr>().map(|p| p.0))
        .or_else(|| ext.get::<SocketAddr>().copied())
}

struct IncomingRequestScope {
    peer_addr: Option<SocketAddr>,
    extensions: Arc<Extensions>,
}

tokio::task_local! {
    static INCOMING_SCOPE: IncomingRequestScope;
}

pub async fn with_incoming_request_scope<F: Future>(
    peer_addr: Option<SocketAddr>,
    mut extensions: Extensions,
    fut: F,
) -> F::Output {
    let effective_peer = resolve_peer(peer_addr, &extensions);
    if let Some(addr) = effective_peer
        && extensions.get::<SocketAddr>().is_none()
    {
        extensions.insert(addr);
    }
    with_incoming_request_scope_shared(effective_peer, Arc::new(extensions), fut).await
}

pub async fn with_incoming_request_scope_shared<F: Future>(
    peer_addr: Option<SocketAddr>,
    extensions: Arc<Extensions>,
    fut: F,
) -> F::Output {
    let scope = IncomingRequestScope {
        peer_addr: resolve_peer(peer_addr, &extensions),
        extensions,
    };
    INCOMING_SCOPE.scope(scope, fut).await
}

pub async fn with_incoming_peer_addr<F: Future>(
    peer_addr: Option<SocketAddr>,
    fut: F,
) -> F::Output {
    let mut extensions = Extensions::new();
    if let Some(addr) = peer_addr {
        extensions.insert(addr);
    }
    with_incoming_request_scope_shared(peer_addr, Arc::new(extensions), fut).await
}

pub fn current_incoming_peer_addr() -> Option<SocketAddr> {
    INCOMING_SCOPE.try_with(|s| s.peer_addr).ok().flatten()
}

pub fn current_incoming_extensions() -> Option<Arc<Extensions>> {
    INCOMING_SCOPE.try_with(|s| Arc::clone(&s.extensions)).ok()
}

fn current_incoming_scope() -> (Option<SocketAddr>, Arc<Extensions>) {
    INCOMING_SCOPE
        .try_with(|s| (s.peer_addr, Arc::clone(&s.extensions)))
        .unwrap_or_else(|_| (None, empty_extensions_arc()))
}

#[derive(Debug, Clone)]
pub struct QueryPairs<'a> {
    remaining: &'a str,
}

impl<'a> QueryPairs<'a> {
    pub(crate) const fn new(query: Option<&'a str>) -> Self {
        Self {
            remaining: match query {
                Some(q) => q,
                None => "",
            },
        }
    }
}

impl<'a> Iterator for QueryPairs<'a> {
    type Item = (Cow<'a, str>, Cow<'a, str>);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.remaining.is_empty() {
                return None;
            }
            let (seg, rest) = self
                .remaining
                .split_once('&')
                .unwrap_or((self.remaining, ""));
            self.remaining = rest;
            if seg.is_empty() {
                continue;
            }
            let (k, v) = seg.split_once('=').unwrap_or((seg, ""));
            return Some((
                percent_decode_query_component(k),
                percent_decode_query_component(v),
            ));
        }
    }
}

pub(crate) fn percent_decode_query_component(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    if !bytes.iter().any(|&b| b == b'%' || b == b'+') {
        return Cow::Borrowed(input);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

#[derive(Debug)]
struct ContextCore {
    meta: Arc<RequestMeta>,
    peer_addr: Option<SocketAddr>,
    extensions: Extensions,
    shared_extensions: Arc<Extensions>,
    actor_hash: [u8; 32],
    response_headers: HeaderMap,
}

impl Clone for ContextCore {
    fn clone(&self) -> Self {
        Self {
            meta: Arc::clone(&self.meta),
            peer_addr: self.peer_addr,
            extensions: Extensions::new(),
            shared_extensions: Arc::clone(&self.shared_extensions),
            actor_hash: self.actor_hash,
            response_headers: self.response_headers.clone(),
        }
    }
}

impl ContextCore {
    fn new(headers: HeaderMap, uri: Uri, actor_hash: [u8; 32]) -> Self {
        let (scoped_peer, shared_extensions) = current_incoming_scope();
        let peer_addr = resolve_peer(scoped_peer, &shared_extensions);
        Self {
            meta: Arc::new(RequestMeta {
                headers,
                uri,
                peer_addr,
                params: empty_params_arc(),
                extensions: Arc::clone(&shared_extensions),
            }),
            peer_addr,
            extensions: Extensions::new(),
            shared_extensions,
            actor_hash,
            response_headers: HeaderMap::new(),
        }
    }

    fn from_meta(meta: Arc<RequestMeta>, actor_hash: [u8; 32]) -> Self {
        let (scoped_peer, scoped_extensions) = current_incoming_scope();
        let shared_extensions = if meta.extensions.is_empty() {
            scoped_extensions
        } else {
            Arc::clone(&meta.extensions)
        };
        let peer_addr = resolve_peer(meta.peer_addr.or(scoped_peer), &shared_extensions);
        Self {
            meta,
            peer_addr,
            extensions: Extensions::new(),
            shared_extensions,
            actor_hash,
            response_headers: HeaderMap::new(),
        }
    }

    fn set_cookie(&mut self, cookie: impl TryInto<HeaderValue>) -> Result<()> {
        let value = cookie
            .try_into()
            .map_err(|_| Error::internal("invalid Set-Cookie header value"))?;
        self.response_headers.append(header::SET_COOKIE, value);
        Ok(())
    }

    fn set_cookie_with(&mut self, cookie: Cookie) -> Result<()> {
        self.response_headers
            .append(header::SET_COOKIE, HeaderValue::try_from(cookie)?);
        Ok(())
    }

    fn seal_cookie_with<T: HandlePayload>(
        &mut self,
        codec: &HandleCodec,
        mut cookie: Cookie,
        value: &T,
        ttl_secs: i64,
    ) -> Result<()> {
        let token = seal_cookie_token(codec, cookie.name(), value, ttl_secs)?;
        if cookie.get_max_age().is_none() {
            cookie = cookie.max_age(ttl_secs);
        }
        self.set_cookie_with(cookie.with_value(token))
    }
}

macro_rules! delegate_context_core {
    () => {
        pub fn request_meta(&self) -> Arc<RequestMeta> {
            Arc::clone(&self.core.meta)
        }

        pub fn headers(&self) -> &HeaderMap {
            &self.core.meta.headers
        }

        pub fn uri(&self) -> &Uri {
            &self.core.meta.uri
        }

        pub fn query(&self) -> Option<&str> {
            self.core.meta.uri.query()
        }

        pub fn query_pairs(&self) -> QueryPairs<'_> {
            QueryPairs::new(self.query())
        }

        pub fn query_param(&self, key: &str) -> Option<Cow<'_, str>> {
            self.query_pairs()
                .find_map(|(k, v)| (k == key).then_some(v))
        }

        pub const fn peer_addr(&self) -> Option<SocketAddr> {
            self.core.peer_addr
        }

        pub fn set_peer_addr(&mut self, peer_addr: Option<SocketAddr>) {
            self.core.peer_addr = peer_addr;
        }

        #[must_use]
        pub const fn with_peer_addr(mut self, peer_addr: Option<SocketAddr>) -> Self {
            self.core.peer_addr = peer_addr;
            self
        }

        pub fn extension<T: Send + Sync + 'static>(&self) -> Option<&T> {
            self.core
                .extensions
                .get::<T>()
                .or_else(|| self.core.shared_extensions.get::<T>())
        }

        /// Returns the local extensions map if non-empty, or the shared request extensions otherwise.
        pub fn extensions(&self) -> &Extensions {
            if self.core.extensions.is_empty() {
                &self.core.shared_extensions
            } else {
                &self.core.extensions
            }
        }

        pub fn shared_extensions(&self) -> &Extensions {
            &self.core.shared_extensions
        }

        pub const fn extensions_mut(&mut self) -> &mut Extensions {
            &mut self.core.extensions
        }

        #[must_use]
        pub fn with_extensions(mut self, extensions: Extensions) -> Self {
            self.core.extensions = extensions;
            self
        }

        #[must_use]
        pub fn with_shared_extensions(mut self, extensions: Arc<Extensions>) -> Self {
            self.core.shared_extensions = extensions;
            self
        }

        pub const fn actor_hash(&self) -> [u8; 32] {
            self.core.actor_hash
        }

        pub fn response_headers(&self) -> &HeaderMap {
            &self.core.response_headers
        }

        pub fn response_headers_mut(&mut self) -> &mut HeaderMap {
            &mut self.core.response_headers
        }

        pub fn cookie(&self, name: &str) -> Option<&str> {
            parse_cookie(&self.core.meta.headers, name)
        }

        pub fn set_cookie(&mut self, cookie: impl TryInto<HeaderValue>) -> Result<()> {
            self.core.set_cookie(cookie)
        }

        pub fn set_cookie_with(&mut self, cookie: Cookie) -> Result<()> {
            self.core.set_cookie_with(cookie)
        }

        pub fn clear_cookie(&mut self, name: &str) -> Result<()> {
            self.core.set_cookie_with(Cookie::removal(name))
        }

        pub fn seal_cookie<T: HandlePayload>(
            &mut self,
            name: &str,
            value: &T,
            ttl_secs: i64,
        ) -> Result<()> {
            self.seal_cookie_with(Cookie::named(name).max_age(ttl_secs), value, ttl_secs)
        }

        pub fn take_response_headers(&mut self) -> HeaderMap {
            mem::take(&mut self.core.response_headers)
        }
    };
}

#[derive(Debug, Clone)]
pub struct RequestContext {
    core: ContextCore,
    handle_codec: Arc<HandleCodec>,
    mutation_effect: Option<RpcMutationEffect>,
}

impl RequestContext {
    pub fn new(
        headers: HeaderMap,
        uri: Uri,
        actor_hash: [u8; 32],
        handle_codec: Arc<HandleCodec>,
    ) -> Self {
        Self {
            core: ContextCore::new(headers, uri, actor_hash),
            handle_codec,
            mutation_effect: None,
        }
    }

    pub fn from_meta(
        meta: Arc<RequestMeta>,
        actor_hash: [u8; 32],
        handle_codec: Arc<HandleCodec>,
    ) -> Self {
        Self {
            core: ContextCore::from_meta(meta, actor_hash),
            handle_codec,
            mutation_effect: None,
        }
    }

    delegate_context_core!();

    pub fn handle_codec(&self) -> &HandleCodec {
        &self.handle_codec
    }

    pub fn handle_codec_arc(&self) -> Arc<HandleCodec> {
        Arc::clone(&self.handle_codec)
    }

    pub fn seal_cookie_with<T: HandlePayload>(
        &mut self,
        cookie: Cookie,
        value: &T,
        ttl_secs: i64,
    ) -> Result<()> {
        self.core
            .seal_cookie_with(&self.handle_codec, cookie, value, ttl_secs)
    }

    pub fn open_cookie<T: HandlePayload>(&self, name: &str) -> Result<Option<T>> {
        open_cookie_token(&self.handle_codec, &self.core.meta.headers, name)
    }

    pub fn redirect(&mut self, location: impl Into<String>) {
        self.mutation_effect = Some(RpcMutationEffect::Redirect(location.into()));
    }

    pub fn revalidate(&mut self) {
        self.mutation_effect = Some(RpcMutationEffect::Revalidate);
    }

    pub fn revalidate_path(&mut self, path: impl Into<String>) {
        self.mutation_effect = Some(RpcMutationEffect::RevalidatePath(path.into()));
    }

    pub const fn mutation_effect(&self) -> Option<&RpcMutationEffect> {
        self.mutation_effect.as_ref()
    }

    pub const fn take_mutation_effect(&mut self) -> Option<RpcMutationEffect> {
        self.mutation_effect.take()
    }

    pub fn open<T: HandlePayload>(&self, handle: &ServerHandle<T>) -> Result<T> {
        self.open_stateless_inner(handle, &self.core.actor_hash, false)
    }

    pub fn open_for_user<T: HandlePayload>(
        &self,
        handle: &ServerHandle<T>,
        user_id: &[u8],
    ) -> Result<T> {
        self.open_stateless_inner(handle, &user_actor_hash(user_id), true)
    }

    fn open_stateless_inner<T: HandlePayload>(
        &self,
        handle: &ServerHandle<T>,
        actor_hash: &[u8; 32],
        expect_user_bound: bool,
    ) -> Result<T> {
        if handle.mode() != HandleMode::Stateless {
            return Err(Error::bad_request("expected stateless ServerHandle"));
        }
        let opened = self.handle_codec.open_stateless(
            handle.bytes(),
            T::SCHEMA_ID,
            now_unix(),
            actor_hash,
        )?;
        if ((opened.flags & HANDLE_FLAG_BIND_USER_ID) != 0) != expect_user_bound {
            return Err(Error::unauthorized(if expect_user_bound {
                "handle is not bound to a user"
            } else {
                "user-bound handle requires user verification"
            }));
        }
        T::decode_handle(&opened.plaintext)
            .ok_or_else(|| Error::bad_request("failed to decode stateless ServerHandle payload"))
    }

    fn check_vault_mode<T>(handle: &ServerHandle<T>) -> Result<()> {
        if handle.mode() != HandleMode::Vault {
            return Err(Error::bad_request("expected vault ServerHandle"));
        }
        Ok(())
    }

    pub fn with_vault<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        f: impl FnOnce(&T) -> R,
    ) -> Result<R> {
        Self::check_vault_mode(handle)?;
        vault
            .with_entry(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &self.core.actor_hash,
                f,
            )
            .map_err(Error::from)
    }

    pub fn with_vault_for_user<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
        f: impl FnOnce(&T) -> R,
    ) -> Result<R> {
        Self::check_vault_mode(handle)?;
        vault
            .with_entry(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &user_actor_hash(user_id),
                f,
            )
            .map_err(Error::from)
    }

    pub fn with_vault_mut<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R> {
        Self::check_vault_mode(handle)?;
        vault
            .with_entry_mut(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &self.core.actor_hash,
                f,
            )
            .map_err(Error::from)
    }

    pub fn with_vault_mut_for_user<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R> {
        Self::check_vault_mode(handle)?;
        vault
            .with_entry_mut(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &user_actor_hash(user_id),
                f,
            )
            .map_err(Error::from)
    }

    pub fn get_vault_cloned<T: VaultPayload + Clone>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
    ) -> Result<T> {
        self.with_vault(vault, handle, Clone::clone)
    }

    pub fn get_vault_cloned_for_user<T: VaultPayload + Clone>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
    ) -> Result<T> {
        self.with_vault_for_user(vault, handle, user_id, Clone::clone)
    }

    pub fn remove_vault<T: VaultPayload>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
    ) -> Result<T> {
        Self::check_vault_mode(handle)?;
        vault
            .remove(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &self.core.actor_hash,
            )
            .map_err(Error::from)
    }

    pub fn remove_vault_for_user<T: VaultPayload>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
    ) -> Result<T> {
        Self::check_vault_mode(handle)?;
        vault
            .remove(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                &user_actor_hash(user_id),
            )
            .map_err(Error::from)
    }
}

#[derive(Debug)]
pub struct PageContext<'a> {
    ssr: &'a mut SsrContext,
    core: ContextCore,
    params: Arc<[(&'static str, String)]>,
    swap_depth: usize,
}

impl<'a> PageContext<'a> {
    pub fn new(
        ssr: &'a mut SsrContext,
        headers: HeaderMap,
        uri: Uri,
        actor_hash: [u8; 32],
    ) -> Self {
        Self {
            ssr,
            core: ContextCore::new(headers, uri, actor_hash),
            params: empty_params_arc(),
            swap_depth: 0,
        }
    }

    pub fn from_meta(
        ssr: &'a mut SsrContext,
        meta: Arc<RequestMeta>,
        actor_hash: [u8; 32],
    ) -> Self {
        let params = Arc::clone(&meta.params);
        Self {
            ssr,
            core: ContextCore::from_meta(meta, actor_hash),
            params,
            swap_depth: 0,
        }
    }

    delegate_context_core!();

    #[must_use]
    pub const fn with_swap_depth(mut self, swap_depth: usize) -> Self {
        self.swap_depth = swap_depth;
        self
    }

    pub const fn swap_depth(&self) -> usize {
        self.swap_depth
    }

    pub fn set_params(&mut self, params: Vec<(&'static str, String)>) {
        self.params = Arc::from(params);
    }

    pub fn set_params_arc(&mut self, params: Arc<[(&'static str, String)]>) {
        self.params = params;
    }

    #[must_use]
    pub fn with_params(mut self, params: Vec<(&'static str, String)>) -> Self {
        self.set_params(params);
        self
    }

    #[must_use]
    pub fn with_params_arc(mut self, params: Arc<[(&'static str, String)]>) -> Self {
        self.set_params_arc(params);
        self
    }

    pub fn params_arc(&self) -> Arc<[(&'static str, String)]> {
        Arc::clone(&self.params)
    }

    pub fn params(&self) -> &[(&'static str, String)] {
        &self.params
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find_map(|(k, v)| (*k == name).then_some(v.as_str()))
    }

    pub fn ssr(&mut self) -> &mut SsrContext {
        self.ssr
    }

    pub fn seal_cookie_with<T: HandlePayload>(
        &mut self,
        cookie: Cookie,
        value: &T,
        ttl_secs: i64,
    ) -> Result<()> {
        let codec = self
            .ssr
            .handle_codec()
            .ok_or(SsrHandleError::MissingCodec)?;
        self.core.seal_cookie_with(codec, cookie, value, ttl_secs)
    }

    pub fn open_cookie<T: HandlePayload>(&self, name: &str) -> Result<Option<T>> {
        let codec = self
            .ssr
            .handle_codec()
            .ok_or(SsrHandleError::MissingCodec)?;
        open_cookie_token(codec, &self.core.meta.headers, name)
    }

    pub fn seal<T: HandlePayload>(&mut self, payload: &T) -> Result<SealedHandle<()>> {
        self.seal_with_ttl(payload, DEFAULT_HANDLE_TTL_SECS)
    }

    pub fn seal_with_ttl<T: HandlePayload>(
        &mut self,
        payload: &T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<()>> {
        let actor = self.core.actor_hash;
        self.seal_inner(payload, 0, ttl_secs, &actor)
    }

    pub fn seal_for_user<T: HandlePayload>(
        &mut self,
        payload: &T,
        user_id: &[u8],
        ttl_secs: i64,
    ) -> Result<SealedHandle<()>> {
        self.seal_inner(
            payload,
            HANDLE_FLAG_BIND_USER_ID,
            ttl_secs,
            &user_actor_hash(user_id),
        )
    }

    fn seal_inner<T: HandlePayload>(
        &mut self,
        payload: &T,
        flags: u16,
        ttl_secs: i64,
        actor_hash: &[u8; 32],
    ) -> Result<SealedHandle<()>> {
        let slot = self.ssr.seal_stateless_handle_for(
            T::SCHEMA_ID,
            flags,
            now_unix().saturating_add(ttl_secs),
            actor_hash,
            &payload.encode_handle(),
        )?;
        Ok(SealedHandle::from_slot(slot))
    }

    pub fn mint_vault<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
    ) -> Result<SealedHandle<()>> {
        self.mint_vault_with(vault, value, DEFAULT_HANDLE_TTL_SECS)
    }

    pub fn mint_vault_with<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<()>> {
        let actor = self.core.actor_hash;
        self.mint_vault_inner(vault, value, ttl_secs, &actor)
    }

    pub fn mint_vault_for_user<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        user_id: &[u8],
        value: T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<()>> {
        self.mint_vault_inner(vault, value, ttl_secs, &user_actor_hash(user_id))
    }

    fn mint_vault_inner<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
        ttl_secs: i64,
        actor_hash: &[u8; 32],
    ) -> Result<SealedHandle<()>> {
        let codec = self
            .ssr
            .handle_codec()
            .ok_or(SsrHandleError::MissingCodec)?;
        let token =
            vault.mint_handle(codec, T::SCHEMA_ID, ttl_secs, now_unix(), actor_hash, value)?;
        Ok(SealedHandle::from_slot(
            self.ssr.register_handle_slot(HandleMode::Vault, &token),
        ))
    }
}
