use std::fmt;
use std::marker::PhantomData;
use std::time::{SystemTime, UNIX_EPOCH};

use kelva_kbp::{TaggedSlot, handle_schema_id};

pub const DEFAULT_HANDLE_TTL_SECS: i64 = 3600;

pub const fn schema_id(name: &str) -> u16 {
    handle_schema_id(name)
}

pub trait HandlePayload: Sized {
    const SCHEMA_ID: u16;
    fn encode_handle(&self) -> Vec<u8>;
    fn decode_handle(bytes: &[u8]) -> Option<Self>;
}

pub trait VaultPayload: Send + Sync + 'static {
    const SCHEMA_ID: u16;
}

pub struct SealedHandle<T = ()> {
    slot: TaggedSlot,
    _tag: PhantomData<fn() -> T>,
}

impl<T> Copy for SealedHandle<T> {}

impl<T> Clone for SealedHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for SealedHandle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot
    }
}

impl<T> Eq for SealedHandle<T> {}

impl<T> fmt::Debug for SealedHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedHandle")
            .field("slot", &self.slot)
            .finish()
    }
}

impl<T> SealedHandle<T> {
    pub const fn from_slot(slot: TaggedSlot) -> Self {
        Self {
            slot,
            _tag: PhantomData,
        }
    }

    pub const fn as_slot(self) -> TaggedSlot {
        self.slot
    }

    pub const fn into_slot(self) -> TaggedSlot {
        self.slot
    }

    pub const fn cast<U>(self) -> SealedHandle<U> {
        SealedHandle {
            slot: self.slot,
            _tag: PhantomData,
        }
    }
}

impl<T> From<SealedHandle<T>> for TaggedSlot {
    fn from(handle: SealedHandle<T>) -> Self {
        handle.slot
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
