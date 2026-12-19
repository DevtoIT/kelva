use std::fmt;
use std::marker::PhantomData;

pub const KBP_MAGIC: [u8; 4] = *b"KLVA";
pub const WIRE_VERSION: u16 = 1;
pub const HEADER_LEN: usize = 48;

pub const FLAG_LITTLE_ENDIAN: u16 = 1 << 0;
pub const FLAG_DELTA_FRAME: u16 = 1 << 1;

pub const NO_PARENT_SCOPE: u32 = u32::MAX;
pub const LEXICAL_SCOPE_SENTINEL: u16 = 0xFFFF;
pub const STR_LEN_PREFIX_SENTINEL: u16 = 0xFFFF;

pub const fn pack_id(frame_id: u16, local_id: u16) -> u32 {
    ((frame_id as u32) << 16) | (local_id as u32)
}

pub const fn unpack_id(id: u32) -> (u16, u16) {
    ((id >> 16) as u16, (id & 0xFFFF) as u16)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HandleMode {
    Stateless = 0x01,
    Vault = 0x02,
}

impl HandleMode {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(Self::Stateless),
            0x02 => Some(Self::Vault),
            _ => None,
        }
    }
}

pub struct ServerHandle<Tag = ()> {
    mode: HandleMode,
    bytes: Vec<u8>,
    _tag: PhantomData<fn() -> Tag>,
}

impl<Tag> Clone for ServerHandle<Tag> {
    fn clone(&self) -> Self {
        Self {
            mode: self.mode,
            bytes: self.bytes.clone(),
            _tag: PhantomData,
        }
    }
}

impl<Tag> PartialEq for ServerHandle<Tag> {
    fn eq(&self, other: &Self) -> bool {
        self.mode == other.mode && self.bytes == other.bytes
    }
}

impl<Tag> Eq for ServerHandle<Tag> {}

impl<Tag> fmt::Debug for ServerHandle<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerHandle")
            .field("mode", &self.mode)
            .field("len", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl<Tag> ServerHandle<Tag> {
    pub const fn new(mode: HandleMode, bytes: Vec<u8>) -> Self {
        Self {
            mode,
            bytes,
            _tag: PhantomData,
        }
    }

    pub const fn stateless(bytes: Vec<u8>) -> Self {
        Self::new(HandleMode::Stateless, bytes)
    }

    pub const fn vault(bytes: Vec<u8>) -> Self {
        Self::new(HandleMode::Vault, bytes)
    }

    pub const fn mode(&self) -> HandleMode {
        self.mode
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_parts(self) -> (HandleMode, Vec<u8>) {
        (self.mode, self.bytes)
    }

    pub fn cast<U>(self) -> ServerHandle<U> {
        ServerHandle {
            mode: self.mode,
            bytes: self.bytes,
            _tag: PhantomData,
        }
    }
}

impl<Tag> From<(HandleMode, Vec<u8>)> for ServerHandle<Tag> {
    fn from((mode, bytes): (HandleMode, Vec<u8>)) -> Self {
        Self::new(mode, bytes)
    }
}

impl<Tag> From<ServerHandle<Tag>> for (HandleMode, Vec<u8>) {
    fn from(handle: ServerHandle<Tag>) -> Self {
        handle.into_parts()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Tag {
    NullOrUndefined = 0x00,
    Bool = 0x01,
    Int32OrUInt32 = 0x02,
    Float64 = 0x03,
    Int64OrBigInt = 0x04,
    Timestamp = 0x05,
    Utf8Str = 0x06,
    Bytes = 0x07,
    Array = 0x08,
    Map = 0x09,
    Set = 0x0A,
    Struct = 0x0B,
    TaggedEnum = 0x0C,
    SignalRef = 0x0E,
    ServerHandle = 0x0F,
}

impl Tag {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(Self::NullOrUndefined),
            0x01 => Some(Self::Bool),
            0x02 => Some(Self::Int32OrUInt32),
            0x03 => Some(Self::Float64),
            0x04 => Some(Self::Int64OrBigInt),
            0x05 => Some(Self::Timestamp),
            0x06 => Some(Self::Utf8Str),
            0x07 => Some(Self::Bytes),
            0x08 => Some(Self::Array),
            0x09 => Some(Self::Map),
            0x0A => Some(Self::Set),
            0x0B => Some(Self::Struct),
            0x0C => Some(Self::TaggedEnum),
            0x0E => Some(Self::SignalRef),
            0x0F => Some(Self::ServerHandle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BindingKind {
    TextFull = 0x00,
    TextPart = 0x01,
    Attr = 0x02,
    BoolAttr = 0x03,
    ClassToggle = 0x04,
    StyleProp = 0x05,
    StructuralBlock = 0x06,
}

impl BindingKind {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(Self::TextFull),
            0x01 => Some(Self::TextPart),
            0x02 => Some(Self::Attr),
            0x03 => Some(Self::BoolAttr),
            0x04 => Some(Self::ClassToggle),
            0x05 => Some(Self::StyleProp),
            0x06 => Some(Self::StructuralBlock),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaggedSlot {
    pub tag: u8,
    pub subtype: u8,
    pub meta: u16,
    pub payload: u32,
}

impl TaggedSlot {
    pub const SIZE: usize = 8;

    pub const fn new(tag: Tag, subtype: u8, meta: u16, payload: u32) -> Self {
        Self {
            tag: tag.as_u8(),
            subtype,
            meta,
            payload,
        }
    }

    pub const fn null() -> Self {
        Self::new(Tag::NullOrUndefined, 0, 0, 0)
    }

    pub const fn undefined() -> Self {
        Self::new(Tag::NullOrUndefined, 1, 0, 0)
    }

    pub const fn bool(value: bool) -> Self {
        Self::new(Tag::Bool, 0, 0, value as u32)
    }

    pub const fn i32(value: i32) -> Self {
        Self::new(Tag::Int32OrUInt32, 0, 0, value.cast_unsigned())
    }

    pub const fn u32(value: u32) -> Self {
        Self::new(Tag::Int32OrUInt32, 1, 0, value)
    }

    pub const fn f64_at(arena_off: u32) -> Self {
        Self::new(Tag::Float64, 0, 0, arena_off)
    }

    pub const fn i64_at(arena_off: u32) -> Self {
        Self::new(Tag::Int64OrBigInt, 0, 1, arena_off)
    }

    pub const fn timestamp_at(arena_off: u32) -> Self {
        Self::new(Tag::Timestamp, 0, 0, arena_off)
    }

    pub const fn utf8_str(meta_len: u16, str_off: u32) -> Self {
        Self::new(Tag::Utf8Str, 0, meta_len, str_off)
    }

    pub const fn bytes_at(arena_off: u32) -> Self {
        Self::new(Tag::Bytes, 0, 0, arena_off)
    }

    pub const fn array_at(elem_stride: u16, arena_off: u32) -> Self {
        Self::new(Tag::Array, 0, elem_stride, arena_off)
    }

    pub const fn map_at(arena_off: u32) -> Self {
        Self::new(Tag::Map, 0, 0, arena_off)
    }

    pub const fn set_at(arena_off: u32) -> Self {
        Self::new(Tag::Set, 0, 0, arena_off)
    }

    pub const fn struct_at(schema_id: u16, arena_off: u32) -> Self {
        Self::new(Tag::Struct, 0, schema_id, arena_off)
    }

    pub const fn tagged_enum_at(schema_id: u16, variant_idx: u8, arena_off: u32) -> Self {
        Self::new(Tag::TaggedEnum, variant_idx, schema_id, arena_off)
    }

    pub const fn signal_ref(signal_id: u32) -> Self {
        Self::new(Tag::SignalRef, 0, 0, signal_id)
    }

    pub const fn server_handle(mode_subtype: u8, handle_ref: u32) -> Self {
        Self::new(Tag::ServerHandle, mode_subtype, 0, handle_ref)
    }

    pub const fn tag_kind(self) -> Option<Tag> {
        Tag::from_u8(self.tag)
    }

    pub const fn to_le_bytes(self) -> [u8; Self::SIZE] {
        let meta = self.meta.to_le_bytes();
        let payload = self.payload.to_le_bytes();
        [
            self.tag,
            self.subtype,
            meta[0],
            meta[1],
            payload[0],
            payload[1],
            payload[2],
            payload[3],
        ]
    }

    pub const fn from_le_bytes(bytes: [u8; Self::SIZE]) -> Self {
        Self {
            tag: bytes[0],
            subtype: bytes[1],
            meta: u16::from_le_bytes([bytes[2], bytes[3]]),
            payload: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        }
    }

    pub fn write_to(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
}
