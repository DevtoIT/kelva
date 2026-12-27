use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasher, Hash};
use std::marker::PhantomData;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

#[derive(Debug, Clone)]
pub struct HandleReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> HandleReader<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    pub const fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub fn read_exact(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        if end > self.bytes.len() {
            return None;
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Some(slice)
    }

    pub fn read_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let slice = self.read_exact(N)?;
        slice.try_into().ok()
    }

    pub fn read_u32_len(&mut self) -> Option<usize> {
        let raw = u32::from_le_bytes(self.read_array::<4>()?);
        usize::try_from(raw).ok()
    }
}

const fn field_tag_str(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut hash: u32 = 0x811C_9DC5;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

const fn field_tag_mix(acc: u32, tag: u32) -> u32 {
    let mut hash = acc ^ (tag & 0xFF);
    hash = hash.wrapping_mul(0x0100_0193);
    hash ^= (tag >> 8) & 0xFF;
    hash = hash.wrapping_mul(0x0100_0193);
    hash ^= (tag >> 16) & 0xFF;
    hash = hash.wrapping_mul(0x0100_0193);
    hash ^= (tag >> 24) & 0xFF;
    hash.wrapping_mul(0x0100_0193)
}

pub trait HandleFieldCodec: Sized {
    const FIELD_SCHEMA_TAG: u32 = 0;
    fn encode_handle_field(&self, out: &mut Vec<u8>);
    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self>;
}

impl HandleFieldCodec for () {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("()");
    fn encode_handle_field(&self, _out: &mut Vec<u8>) {}

    fn decode_handle_field(_reader: &mut HandleReader<'_>) -> Option<Self> {
        Some(())
    }
}

impl HandleFieldCodec for bool {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("bool");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        match reader.read_array::<1>()?[0] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

macro_rules! impl_num_field_codec {
    ($($ty:ty => $len:literal),* $(,)?) => {
        $(
            impl HandleFieldCodec for $ty {
                const FIELD_SCHEMA_TAG: u32 = field_tag_str(stringify!($ty));
                fn encode_handle_field(&self, out: &mut Vec<u8>) {
                    out.extend_from_slice(&self.to_le_bytes());
                }

                fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
                    Some(<$ty>::from_le_bytes(reader.read_array::<$len>()?))
                }
            }
        )*
    };
}

impl_num_field_codec!(
    u8 => 1,
    u16 => 2,
    u32 => 4,
    u64 => 8,
    u128 => 16,
    i8 => 1,
    i16 => 2,
    i32 => 4,
    i64 => 8,
    i128 => 16,
    f32 => 4,
    f64 => 8,
);

impl HandleFieldCodec for usize {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("usize");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        (*self as u64).encode_handle_field(out);
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        usize::try_from(u64::decode_handle_field(reader)?).ok()
    }
}

impl HandleFieldCodec for isize {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("isize");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        (*self as i64).encode_handle_field(out);
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        isize::try_from(i64::decode_handle_field(reader)?).ok()
    }
}

impl HandleFieldCodec for char {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("char");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        u32::from(*self).encode_handle_field(out);
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        char::from_u32(u32::decode_handle_field(reader)?)
    }
}

impl HandleFieldCodec for String {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("String");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        let len = u32::try_from(self.len()).expect("handle string field exceeds u32::MAX");
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(self.as_bytes());
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        let len = reader.read_u32_len()?;
        let bytes = reader.read_exact(len)?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }
}

impl<T: HandleFieldCodec> HandleFieldCodec for Box<T> {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(field_tag_str("Box"), T::FIELD_SCHEMA_TAG);
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        self.as_ref().encode_handle_field(out);
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        T::decode_handle_field(reader).map(Self::new)
    }
}

impl<T: HandleFieldCodec> HandleFieldCodec for Option<T> {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(field_tag_str("Option"), T::FIELD_SCHEMA_TAG);
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(val) => {
                out.push(1);
                val.encode_handle_field(out);
            }
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        match reader.read_array::<1>()?[0] {
            0 => Some(None),
            1 => T::decode_handle_field(reader).map(Some),
            _ => None,
        }
    }
}

const MAX_ZERO_BYTE_COLLECTION_LEN: usize = 4096;

fn write_len_prefix(len: usize, ty: &str, out: &mut Vec<u8>) {
    let len = u32::try_from(len).unwrap_or_else(|_| panic!("handle {ty} field exceeds u32::MAX"));
    out.extend_from_slice(&len.to_le_bytes());
}

fn decode_collection<C, T: HandleFieldCodec>(
    reader: &mut HandleReader<'_>,
    make: impl FnOnce(usize) -> C,
    mut push: impl FnMut(&mut C, T),
) -> Option<C> {
    let len = reader.read_u32_len()?;
    let mut out = make(len.min(reader.remaining()).min(4096));
    for _ in 0..len {
        let before = reader.remaining();
        let item = T::decode_handle_field(reader)?;
        if reader.remaining() == before && len > MAX_ZERO_BYTE_COLLECTION_LEN {
            return None;
        }
        push(&mut out, item);
    }
    Some(out)
}

impl<T: HandleFieldCodec> HandleFieldCodec for Vec<T> {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(field_tag_str("Vec"), T::FIELD_SCHEMA_TAG);
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        write_len_prefix(self.len(), "Vec", out);
        for item in self {
            item.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        decode_collection(reader, Self::with_capacity, Self::push)
    }
}

impl<T: HandleFieldCodec, const N: usize> HandleFieldCodec for [T; N] {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(
        field_tag_mix(field_tag_str("Array"), T::FIELD_SCHEMA_TAG),
        N as u32,
    );
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        for item in self {
            item.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        let mut items = Vec::with_capacity(N.min(reader.remaining().saturating_add(1)).min(4096));
        for _ in 0..N {
            items.push(T::decode_handle_field(reader)?);
        }
        items.try_into().ok()
    }
}

impl<K: HandleFieldCodec + Ord, V: HandleFieldCodec> HandleFieldCodec for BTreeMap<K, V> {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(
        field_tag_mix(field_tag_str("BTreeMap"), K::FIELD_SCHEMA_TAG),
        V::FIELD_SCHEMA_TAG,
    );
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        write_len_prefix(self.len(), "BTreeMap", out);
        for (k, v) in self {
            k.encode_handle_field(out);
            v.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        decode_collection(
            reader,
            |_| Self::new(),
            |m, (k, v)| {
                m.insert(k, v);
            },
        )
    }
}

impl<T: HandleFieldCodec + Ord> HandleFieldCodec for BTreeSet<T> {
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(field_tag_str("BTreeSet"), T::FIELD_SCHEMA_TAG);
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        write_len_prefix(self.len(), "BTreeSet", out);
        for item in self {
            item.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        decode_collection(
            reader,
            |_| Self::new(),
            |s, item| {
                s.insert(item);
            },
        )
    }
}

impl<K, V, S> HandleFieldCodec for HashMap<K, V, S>
where
    K: HandleFieldCodec + Eq + Hash,
    V: HandleFieldCodec,
    S: BuildHasher + Default,
{
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(
        field_tag_mix(field_tag_str("HashMap"), K::FIELD_SCHEMA_TAG),
        V::FIELD_SCHEMA_TAG,
    );
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        write_len_prefix(self.len(), "HashMap", out);
        for (k, v) in self {
            k.encode_handle_field(out);
            v.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        decode_collection(
            reader,
            |cap| Self::with_capacity_and_hasher(cap, S::default()),
            |m, (k, v)| {
                m.insert(k, v);
            },
        )
    }
}

impl<T, S> HandleFieldCodec for HashSet<T, S>
where
    T: HandleFieldCodec + Eq + Hash,
    S: BuildHasher + Default,
{
    const FIELD_SCHEMA_TAG: u32 = field_tag_mix(field_tag_str("HashSet"), T::FIELD_SCHEMA_TAG);
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        write_len_prefix(self.len(), "HashSet", out);
        for item in self {
            item.encode_handle_field(out);
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        decode_collection(
            reader,
            |cap| Self::with_capacity_and_hasher(cap, S::default()),
            |s, item| {
                s.insert(item);
            },
        )
    }
}

impl HandleFieldCodec for SystemTime {
    const FIELD_SCHEMA_TAG: u32 = field_tag_str("SystemTime");
    fn encode_handle_field(&self, out: &mut Vec<u8>) {
        match self.duration_since(UNIX_EPOCH) {
            Ok(dur) => {
                let secs = i64::try_from(dur.as_secs()).unwrap_or(i64::MAX);
                secs.encode_handle_field(out);
                dur.subsec_nanos().encode_handle_field(out);
            }
            Err(err) => {
                let dur = err.duration();
                let subsec = dur.subsec_nanos();
                let (secs, nanos) = if subsec == 0 {
                    let neg_secs = i64::try_from(dur.as_secs())
                        .map_or(i64::MIN, |s| s.checked_neg().unwrap_or(i64::MIN));
                    (neg_secs, 0)
                } else {
                    let floor_secs = i64::try_from(dur.as_secs())
                        .ok()
                        .and_then(i64::checked_neg)
                        .and_then(|neg| neg.checked_sub(1))
                        .unwrap_or(i64::MIN);
                    (floor_secs, 1_000_000_000 - subsec)
                };
                secs.encode_handle_field(out);
                nanos.encode_handle_field(out);
            }
        }
    }

    fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
        let secs = i64::decode_handle_field(reader)?;
        let nanos = u32::decode_handle_field(reader)?;
        if nanos >= 1_000_000_000 {
            return None;
        }
        if secs >= 0 {
            UNIX_EPOCH.checked_add(Duration::new(secs as u64, nanos))
        } else if nanos == 0 {
            UNIX_EPOCH.checked_sub(Duration::new(secs.unsigned_abs(), 0))
        } else {
            let abs_secs = secs.unsigned_abs() - 1;
            UNIX_EPOCH.checked_sub(Duration::new(abs_secs, 1_000_000_000 - nanos))
        }
    }
}

macro_rules! impl_tuple_field_codec {
    ($(($($idx:tt : $T:ident),+)),+ $(,)?) => {
        $(
            impl<$($T: HandleFieldCodec),+> HandleFieldCodec for ($($T,)+) {
                const FIELD_SCHEMA_TAG: u32 = {
                    let mut tag = field_tag_str("Tuple");
                    $(tag = field_tag_mix(tag, $T::FIELD_SCHEMA_TAG);)+
                    tag
                };

                fn encode_handle_field(&self, out: &mut Vec<u8>) {
                    $(self.$idx.encode_handle_field(out);)+
                }

                fn decode_handle_field(reader: &mut HandleReader<'_>) -> Option<Self> {
                    Some(($($T::decode_handle_field(reader)?,)+))
                }
            }
        )+
    };
}

impl_tuple_field_codec!(
    (0: T0),
    (0: T0, 1: T1),
    (0: T0, 1: T1, 2: T2),
    (0: T0, 1: T1, 2: T2, 3: T3),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6, 7: T7),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6, 7: T7, 8: T8),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6, 7: T7, 8: T8, 9: T9),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6, 7: T7, 8: T8, 9: T9, 10: T10),
    (0: T0, 1: T1, 2: T2, 3: T3, 4: T4, 5: T5, 6: T6, 7: T7, 8: T8, 9: T9, 10: T10, 11: T11),
);

macro_rules! impl_builtin_handle_payload {
    ($($ty:ty => $schema:literal),* $(,)?) => {
        $(
            impl HandlePayload for $ty {
                const SCHEMA_ID: u16 = schema_id($schema);

                fn encode_handle(&self) -> Vec<u8> {
                    let mut out = Vec::new();
                    self.encode_handle_field(&mut out);
                    out
                }

                fn decode_handle(bytes: &[u8]) -> Option<Self> {
                    let mut reader = HandleReader::new(bytes);
                    let val = Self::decode_handle_field(&mut reader)?;
                    reader.is_empty().then_some(val)
                }
            }
        )*
    };
}

impl_builtin_handle_payload!(
    () => "()",
    bool => "bool",
    u8 => "u8",
    u16 => "u16",
    u32 => "u32",
    u64 => "u64",
    u128 => "u128",
    usize => "usize",
    i8 => "i8",
    i16 => "i16",
    i32 => "i32",
    i64 => "i64",
    i128 => "i128",
    isize => "isize",
    f32 => "f32",
    f64 => "f64",
    char => "char",
    String => "String",
    Vec<u8> => "Vec<u8>",
    SystemTime => "SystemTime",
);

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
