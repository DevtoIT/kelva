use std::mem;
use std::sync::Arc;

use http::{HeaderMap, HeaderValue, Uri, header};
use kelva_kbp::{HANDLE_FLAG_BIND_USER_ID, HandleCodec, HandleMode, ServerHandle, user_actor_hash};

use crate::error::{Error, Result};
use crate::handle::{DEFAULT_HANDLE_TTL_SECS, HandlePayload, SealedHandle, VaultPayload, now_unix};
use crate::ssr::{SsrContext, SsrHandleError};
use crate::vault::Vault;

#[derive(Debug, Clone)]
pub struct RequestContext {
    headers: HeaderMap,
    uri: Uri,
    actor_hash: [u8; 32],
    handle_codec: Arc<HandleCodec>,
    response_headers: HeaderMap,
}

impl RequestContext {
    pub fn new(
        headers: HeaderMap,
        uri: Uri,
        actor_hash: [u8; 32],
        handle_codec: Arc<HandleCodec>,
    ) -> Self {
        Self {
            headers,
            uri,
            actor_hash,
            handle_codec,
            response_headers: HeaderMap::new(),
        }
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn uri(&self) -> &Uri {
        &self.uri
    }

    pub fn query(&self) -> Option<&str> {
        self.uri.query()
    }

    pub const fn actor_hash(&self) -> [u8; 32] {
        self.actor_hash
    }

    pub fn handle_codec(&self) -> &HandleCodec {
        &self.handle_codec
    }

    pub fn response_headers(&self) -> &HeaderMap {
        &self.response_headers
    }

    pub fn response_headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.response_headers
    }

    pub fn set_cookie(&mut self, cookie: impl TryInto<HeaderValue>) -> Result<()> {
        let value = cookie
            .try_into()
            .map_err(|_| Error::internal("invalid Set-Cookie header value"))?;
        self.response_headers.append(header::SET_COOKIE, value);
        Ok(())
    }

    pub fn take_response_headers(&mut self) -> HeaderMap {
        mem::take(&mut self.response_headers)
    }

    pub fn open<T: HandlePayload>(&self, handle: &ServerHandle<T>) -> Result<T> {
        self.open_stateless_inner(handle, &self.actor_hash, false)
    }

    pub fn open_for_user<T: HandlePayload>(
        &self,
        handle: &ServerHandle<T>,
        user_id: &[u8],
    ) -> Result<T> {
        let uid_hash = user_actor_hash(user_id);
        self.open_stateless_inner(handle, &uid_hash, true)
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
        let is_user_bound = (opened.flags & HANDLE_FLAG_BIND_USER_ID) != 0;
        if is_user_bound != expect_user_bound {
            return Err(Error::unauthorized(if expect_user_bound {
                "handle is not bound to a user"
            } else {
                "user-bound handle requires user verification"
            }));
        }
        T::decode_handle(&opened.plaintext)
            .ok_or_else(|| Error::bad_request("failed to decode stateless ServerHandle payload"))
    }

    pub fn with_vault<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        f: impl FnOnce(&T) -> R,
    ) -> Result<R> {
        self.with_vault_inner(vault, handle, &self.actor_hash, f)
    }

    pub fn with_vault_for_user<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
        f: impl FnOnce(&T) -> R,
    ) -> Result<R> {
        let uid_hash = user_actor_hash(user_id);
        self.with_vault_inner(vault, handle, &uid_hash, f)
    }

    fn with_vault_inner<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        actor_hash: &[u8; 32],
        f: impl FnOnce(&T) -> R,
    ) -> Result<R> {
        if handle.mode() != HandleMode::Vault {
            return Err(Error::bad_request("expected vault ServerHandle"));
        }
        vault
            .with_entry(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                actor_hash,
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
        self.with_vault_mut_inner(vault, handle, &self.actor_hash, f)
    }

    pub fn with_vault_mut_for_user<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R> {
        let uid_hash = user_actor_hash(user_id);
        self.with_vault_mut_inner(vault, handle, &uid_hash, f)
    }

    fn with_vault_mut_inner<T: VaultPayload, R>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        actor_hash: &[u8; 32],
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R> {
        if handle.mode() != HandleMode::Vault {
            return Err(Error::bad_request("expected vault ServerHandle"));
        }
        vault
            .with_entry_mut(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                actor_hash,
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
        self.remove_vault_inner(vault, handle, &self.actor_hash)
    }

    pub fn remove_vault_for_user<T: VaultPayload>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        user_id: &[u8],
    ) -> Result<T> {
        let uid_hash = user_actor_hash(user_id);
        self.remove_vault_inner(vault, handle, &uid_hash)
    }

    fn remove_vault_inner<T: VaultPayload>(
        &self,
        vault: &Vault<T>,
        handle: &ServerHandle<T>,
        actor_hash: &[u8; 32],
    ) -> Result<T> {
        if handle.mode() != HandleMode::Vault {
            return Err(Error::bad_request("expected vault ServerHandle"));
        }
        vault
            .remove(
                &self.handle_codec,
                handle.bytes(),
                T::SCHEMA_ID,
                now_unix(),
                actor_hash,
            )
            .map_err(Error::from)
    }
}

#[derive(Debug)]
pub struct PageContext<'a> {
    ssr: &'a mut SsrContext,
    headers: HeaderMap,
    uri: Uri,
    actor_hash: [u8; 32],
    swap_depth: usize,
    response_headers: HeaderMap,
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
            headers,
            uri,
            actor_hash,
            swap_depth: 0,
            response_headers: HeaderMap::new(),
        }
    }

    #[must_use]
    pub const fn with_swap_depth(mut self, swap_depth: usize) -> Self {
        self.swap_depth = swap_depth;
        self
    }

    pub const fn swap_depth(&self) -> usize {
        self.swap_depth
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn uri(&self) -> &Uri {
        &self.uri
    }

    pub fn query(&self) -> Option<&str> {
        self.uri.query()
    }

    pub const fn actor_hash(&self) -> [u8; 32] {
        self.actor_hash
    }

    pub fn ssr(&mut self) -> &mut SsrContext {
        self.ssr
    }

    pub fn response_headers(&self) -> &HeaderMap {
        &self.response_headers
    }

    pub fn response_headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.response_headers
    }

    pub fn set_cookie(&mut self, cookie: impl TryInto<HeaderValue>) -> Result<()> {
        let value = cookie
            .try_into()
            .map_err(|_| Error::internal("invalid Set-Cookie header value"))?;
        self.response_headers.append(header::SET_COOKIE, value);
        Ok(())
    }

    pub fn take_response_headers(&mut self) -> HeaderMap {
        mem::take(&mut self.response_headers)
    }

    pub fn seal<T: HandlePayload>(&mut self, payload: &T) -> Result<SealedHandle<T>> {
        self.seal_with_ttl(payload, DEFAULT_HANDLE_TTL_SECS)
    }

    pub fn seal_with_ttl<T: HandlePayload>(
        &mut self,
        payload: &T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<T>> {
        let actor_hash = self.actor_hash;
        self.seal_inner(payload, 0, ttl_secs, &actor_hash)
    }

    pub fn seal_for_user<T: HandlePayload>(
        &mut self,
        payload: &T,
        user_id: &[u8],
        ttl_secs: i64,
    ) -> Result<SealedHandle<T>> {
        let uid_hash = user_actor_hash(user_id);
        self.seal_inner(payload, HANDLE_FLAG_BIND_USER_ID, ttl_secs, &uid_hash)
    }

    fn seal_inner<T: HandlePayload>(
        &mut self,
        payload: &T,
        flags: u16,
        ttl_secs: i64,
        actor_hash: &[u8; 32],
    ) -> Result<SealedHandle<T>> {
        let expires_unix = now_unix().saturating_add(ttl_secs);
        let plaintext = payload.encode_handle();
        let slot = self.ssr.seal_stateless_handle_for(
            T::SCHEMA_ID,
            flags,
            expires_unix,
            actor_hash,
            &plaintext,
        )?;
        Ok(SealedHandle::from_slot(slot))
    }

    pub fn mint_vault<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
    ) -> Result<SealedHandle<T>> {
        self.mint_vault_with(vault, value, DEFAULT_HANDLE_TTL_SECS)
    }

    pub fn mint_vault_with<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<T>> {
        let actor_hash = self.actor_hash;
        self.mint_vault_inner(vault, value, ttl_secs, &actor_hash)
    }

    pub fn mint_vault_for_user<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        user_id: &[u8],
        value: T,
        ttl_secs: i64,
    ) -> Result<SealedHandle<T>> {
        let uid_hash = user_actor_hash(user_id);
        self.mint_vault_inner(vault, value, ttl_secs, &uid_hash)
    }

    fn mint_vault_inner<T: VaultPayload>(
        &mut self,
        vault: &Vault<T>,
        value: T,
        ttl_secs: i64,
        actor_hash: &[u8; 32],
    ) -> Result<SealedHandle<T>> {
        let codec = self
            .ssr
            .handle_codec()
            .ok_or(SsrHandleError::MissingCodec)?;
        let token =
            vault.mint_handle(codec, T::SCHEMA_ID, ttl_secs, now_unix(), actor_hash, value)?;
        let slot = self.ssr.register_handle_slot(HandleMode::Vault, &token);
        Ok(SealedHandle::from_slot(slot))
    }
}
