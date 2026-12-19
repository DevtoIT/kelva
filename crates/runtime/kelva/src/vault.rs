use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use kelva_kbp::{
    ACTOR_HASH_LEN, HANDLE_UUID_LEN, HandleCodec, HandleError, HandleMode, TaggedSlot,
    VAULT_HANDLE_LEN, VerifiedVaultHandle,
};

use crate::ssr::SsrContext;

pub const DEFAULT_MAX_VAULT_ENTRIES: usize = 100_000;
const VAULT_SHARDS: usize = 32;
const SHARD_EVICT_INTERVAL: usize = 64;
const CAPACITY_EVICT_COOLDOWN_SECS: i64 = 1;
const NODE_ID_ENV: &str = "KELVA_NODE_ID";
const DEFAULT_NODE_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultError {
    MissingCodec,
    Handle(HandleError),
    WrongNode { expected: u32, actual: u32 },
    NotFound,
    Expired { expires_unix: i64 },
    CapacityExceeded,
    LockPoisoned,
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCodec => f.write_str("SsrContext has no HandleCodec configured"),
            Self::Handle(err) => err.fmt(f),
            Self::WrongNode { expected, actual } => {
                write!(
                    f,
                    "vault handle belongs to origin node {actual}, expected {expected}"
                )
            }
            Self::NotFound => f.write_str("vault handle entry not found"),
            Self::Expired { expires_unix } => {
                write!(f, "vault entry expired at unix timestamp {expires_unix}")
            }
            Self::CapacityExceeded => f.write_str("vault entry capacity exceeded"),
            Self::LockPoisoned => f.write_str("vault lock poisoned after handler panic"),
        }
    }
}

impl Error for VaultError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Handle(err) => Some(err),
            Self::MissingCodec
            | Self::WrongNode { .. }
            | Self::NotFound
            | Self::Expired { .. }
            | Self::CapacityExceeded
            | Self::LockPoisoned => None,
        }
    }
}

impl From<HandleError> for VaultError {
    fn from(err: HandleError) -> Self {
        Self::Handle(err)
    }
}

struct VaultEntry<T> {
    schema_id: u16,
    expires_unix: i64,
    value: T,
}

type VaultMap<T> = HashMap<[u8; HANDLE_UUID_LEN], VaultEntry<T>>;

struct VaultShard<T> {
    mints_since_evict: AtomicUsize,
    last_evict_unix: AtomicI64,
    entries: RwLock<VaultMap<T>>,
}

impl<T> VaultShard<T> {
    fn new() -> Self {
        Self {
            mints_since_evict: AtomicUsize::new(0),
            last_evict_unix: AtomicI64::new(i64::MIN),
            entries: RwLock::new(HashMap::new()),
        }
    }

    fn read_entries(&self) -> Result<RwLockReadGuard<'_, VaultMap<T>>, VaultError> {
        self.entries.read().map_err(|_| VaultError::LockPoisoned)
    }

    fn write_entries(&self) -> Result<RwLockWriteGuard<'_, VaultMap<T>>, VaultError> {
        self.entries.write().map_err(|_| VaultError::LockPoisoned)
    }
}

pub struct Vault<T> {
    origin_node_id: u32,
    max_entries: usize,
    entry_count: AtomicUsize,
    next_evict_shard: AtomicUsize,
    shards: [VaultShard<T>; VAULT_SHARDS],
}

impl<T> fmt::Debug for Vault<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("origin_node_id", &self.origin_node_id)
            .field("max_entries", &self.max_entries)
            .field("entry_count", &self.len())
            .finish_non_exhaustive()
    }
}

impl<T> Default for Vault<T> {
    fn default() -> Self {
        let node_id = env::var(NODE_ID_ENV)
            .ok()
            .and_then(|val| val.parse::<u32>().ok())
            .unwrap_or(DEFAULT_NODE_ID);
        Self::new(node_id)
    }
}

impl<T> Vault<T> {
    pub fn new(origin_node_id: u32) -> Self {
        Self::with_max_entries(origin_node_id, DEFAULT_MAX_VAULT_ENTRIES)
    }

    pub fn with_max_entries(origin_node_id: u32, max_entries: usize) -> Self {
        Self {
            origin_node_id,
            max_entries,
            entry_count: AtomicUsize::new(0),
            next_evict_shard: AtomicUsize::new(0),
            shards: std::array::from_fn(|_| VaultShard::new()),
        }
    }

    pub const fn origin_node_id(&self) -> u32 {
        self.origin_node_id
    }

    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn len(&self) -> usize {
        self.entry_count.load(Ordering::Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn shard_for(&self, uuid: &[u8; HANDLE_UUID_LEN]) -> &VaultShard<T> {
        &self.shards[usize::from(uuid[0]) & (VAULT_SHARDS - 1)]
    }

    fn evict_shard(&self, shard: &VaultShard<T>, now_unix: i64) -> Result<usize, VaultError> {
        let mut map = shard.write_entries()?;
        let evicted = Self::evict_map(&mut map, shard, now_unix);
        if evicted > 0 {
            self.entry_count.fetch_sub(evicted, Ordering::Relaxed);
        }
        Ok(evicted)
    }

    fn evict_map(map: &mut VaultMap<T>, shard: &VaultShard<T>, now_unix: i64) -> usize {
        let before = map.len();
        shard.last_evict_unix.store(now_unix, Ordering::Relaxed);
        map.retain(|_, entry| now_unix < entry.expires_unix);
        before - map.len()
    }

    fn validate_entry(
        entry: &VaultEntry<T>,
        expected_schema_id: u16,
        now_unix: i64,
    ) -> Result<(), VaultError> {
        if entry.schema_id != expected_schema_id {
            return Err(VaultError::Handle(HandleError::SchemaMismatch {
                expected: expected_schema_id,
                actual: entry.schema_id,
            }));
        }
        if now_unix >= entry.expires_unix {
            return Err(VaultError::Expired {
                expires_unix: entry.expires_unix,
            });
        }
        Ok(())
    }

    pub fn mint_handle(
        &self,
        codec: &HandleCodec,
        schema_id: u16,
        ttl_secs: i64,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
        value: T,
    ) -> Result<Vec<u8>, VaultError> {
        let mut handle_uuid = [0u8; HANDLE_UUID_LEN];
        getrandom::fill(&mut handle_uuid)
            .map_err(|_| VaultError::Handle(HandleError::RngFailed))?;
        let expires_unix = now_unix.saturating_add(ttl_secs);
        let token = codec.seal_vault(
            schema_id,
            self.origin_node_id,
            expires_unix,
            handle_uuid,
            actor_hash,
        );

        let shard_idx = usize::from(handle_uuid[0]) & (VAULT_SHARDS - 1);
        let shard = &self.shards[shard_idx];
        {
            let mut map = shard.write_entries()?;
            let periodic_evict = shard
                .mints_since_evict
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1)
                .is_multiple_of(SHARD_EVICT_INTERVAL);
            let at_capacity = self.entry_count.load(Ordering::Relaxed) >= self.max_entries;
            let last_evict = shard.last_evict_unix.load(Ordering::Relaxed);
            let cooldown_elapsed =
                now_unix.saturating_sub(last_evict) >= CAPACITY_EVICT_COOLDOWN_SECS;

            if periodic_evict || (at_capacity && cooldown_elapsed) {
                let evicted = Self::evict_map(&mut map, shard, now_unix);
                if evicted > 0 {
                    self.entry_count.fetch_sub(evicted, Ordering::Relaxed);
                }
            }
            if self.entry_count.load(Ordering::Relaxed) < self.max_entries {
                if map
                    .insert(
                        handle_uuid,
                        VaultEntry {
                            schema_id,
                            expires_unix,
                            value,
                        },
                    )
                    .is_none()
                {
                    self.entry_count.fetch_add(1, Ordering::Relaxed);
                }
                return Ok(token.to_vec());
            }
        }

        let probe_idx = self.next_evict_shard.fetch_add(1, Ordering::Relaxed) & (VAULT_SHARDS - 1);
        if probe_idx != shard_idx {
            let _ = self.evict_shard(&self.shards[probe_idx], now_unix);
        }

        let mut map = shard.write_entries()?;
        if self.entry_count.load(Ordering::Relaxed) >= self.max_entries {
            return Err(VaultError::CapacityExceeded);
        }
        if map
            .insert(
                handle_uuid,
                VaultEntry {
                    schema_id,
                    expires_unix,
                    value,
                },
            )
            .is_none()
        {
            self.entry_count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(token.to_vec())
    }

    pub fn mint_handle_slot(
        &self,
        ctx: &mut SsrContext,
        schema_id: u16,
        ttl_secs: i64,
        now_unix: i64,
        value: T,
    ) -> Result<TaggedSlot, VaultError> {
        let codec = ctx.handle_codec().ok_or(VaultError::MissingCodec)?;
        let token = self.mint_handle(
            codec,
            schema_id,
            ttl_secs,
            now_unix,
            ctx.actor_hash(),
            value,
        )?;
        Ok(ctx.register_handle_slot(HandleMode::Vault, &token))
    }

    pub fn with_entry<R>(
        &self,
        codec: &HandleCodec,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
        f: impl FnOnce(&T) -> R,
    ) -> Result<R, VaultError> {
        let verified =
            self.verify_for_node(codec, token, expected_schema_id, now_unix, actor_hash)?;

        let shard = self.shard_for(&verified.handle_uuid);
        let result = {
            let map = shard.read_entries()?;
            let Some(entry) = map.get(&verified.handle_uuid) else {
                return Err(VaultError::NotFound);
            };
            match Self::validate_entry(entry, expected_schema_id, now_unix) {
                Ok(()) => return Ok(f(&entry.value)),
                Err(err) => err,
            }
        };

        if matches!(result, VaultError::Expired { .. })
            && let Ok(mut map) = shard.write_entries()
            && map.remove(&verified.handle_uuid).is_some()
        {
            self.entry_count.fetch_sub(1, Ordering::Relaxed);
        }
        Err(result)
    }

    pub fn with_entry_mut<R>(
        &self,
        codec: &HandleCodec,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R, VaultError> {
        let verified =
            self.verify_for_node(codec, token, expected_schema_id, now_unix, actor_hash)?;

        let shard = self.shard_for(&verified.handle_uuid);
        let mut map = shard.write_entries()?;
        let Some(entry) = map.get_mut(&verified.handle_uuid) else {
            return Err(VaultError::NotFound);
        };
        if let Err(err) = Self::validate_entry(entry, expected_schema_id, now_unix) {
            if matches!(err, VaultError::Expired { .. })
                && map.remove(&verified.handle_uuid).is_some()
            {
                self.entry_count.fetch_sub(1, Ordering::Relaxed);
            }
            return Err(err);
        }
        Ok(f(&mut entry.value))
    }

    pub fn get_cloned(
        &self,
        codec: &HandleCodec,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> Result<T, VaultError>
    where
        T: Clone,
    {
        self.with_entry(
            codec,
            token,
            expected_schema_id,
            now_unix,
            actor_hash,
            Clone::clone,
        )
    }

    pub fn remove(
        &self,
        codec: &HandleCodec,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> Result<T, VaultError> {
        let verified =
            self.verify_for_node(codec, token, expected_schema_id, now_unix, actor_hash)?;

        let shard = self.shard_for(&verified.handle_uuid);
        let mut map = shard.write_entries()?;
        let Some(entry) = map.remove(&verified.handle_uuid) else {
            return Err(VaultError::NotFound);
        };
        self.entry_count.fetch_sub(1, Ordering::Relaxed);
        Self::validate_entry(&entry, expected_schema_id, now_unix)?;
        Ok(entry.value)
    }

    pub fn evict_expired(&self, now_unix: i64) -> Result<usize, VaultError> {
        let mut total = 0;
        for shard in &self.shards {
            total += self.evict_shard(shard, now_unix)?;
        }
        Ok(total)
    }

    fn verify_for_node(
        &self,
        codec: &HandleCodec,
        token: &[u8],
        expected_schema_id: u16,
        now_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
    ) -> Result<VerifiedVaultHandle, VaultError> {
        let verified = match codec.verify_vault(token, expected_schema_id, now_unix, actor_hash) {
            Ok(v) => v,
            Err(HandleError::Expired { expires_unix }) => {
                if token.len() == VAULT_HANDLE_LEN {
                    let origin_node_id =
                        u32::from_le_bytes([token[4], token[5], token[6], token[7]]);
                    if origin_node_id == self.origin_node_id {
                        let mut uuid = [0u8; HANDLE_UUID_LEN];
                        uuid.copy_from_slice(&token[16..32]);
                        if let Ok(mut map) = self.shard_for(&uuid).write_entries()
                            && map.remove(&uuid).is_some()
                        {
                            self.entry_count.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                }
                return Err(VaultError::Handle(HandleError::Expired { expires_unix }));
            }
            Err(err) => return Err(VaultError::Handle(err)),
        };

        if verified.origin_node_id != self.origin_node_id {
            return Err(VaultError::WrongNode {
                expected: self.origin_node_id,
                actual: verified.origin_node_id,
            });
        }

        Ok(verified)
    }
}
