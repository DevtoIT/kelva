use std::error::Error;
use std::fmt;
use std::str;

use crate::slot::{HandleMode, STR_LEN_PREFIX_SENTINEL, Tag, TaggedSlot, WIRE_VERSION};

pub const KVRQ_MAGIC: [u8; 4] = *b"KVRQ";
pub const KVRQ_HEADER_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcError {
    Truncated,
    InvalidMagic,
    UnsupportedVersion(u16),
    ArgOutOfBounds { index: usize, count: u16 },
    TagMismatch { expected: Tag, actual: u8 },
    InvalidSubtype { tag: Tag, subtype: u8 },
    SchemaMismatch { expected: u16, actual: u16 },
    InvalidAlignment { offset: usize, align: usize },
    OutOfBounds { offset: usize, len: usize },
    InvalidUtf8,
    InvalidBool(u32),
    InvalidStride { expected: u16, actual: u16 },
    ZeroStride,
    InvalidLimbCount { expected: u16, actual: u16 },
    TupleLengthMismatch { expected: u32, actual: u32 },
    UnionVariantMismatch { actual_tag: u8 },
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated KVRQ RPC frame"),
            Self::InvalidMagic => f.write_str("invalid KVRQ magic header"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported KVRQ wire version: {v}"),
            Self::ArgOutOfBounds { index, count } => {
                write!(
                    f,
                    "RPC argument index {index} out of bounds (count {count})"
                )
            }
            Self::TagMismatch { expected, actual } => {
                write!(
                    f,
                    "RPC slot tag mismatch: expected {:?} (0x{:02X}), got 0x{actual:02X}",
                    expected,
                    expected.as_u8()
                )
            }
            Self::InvalidSubtype { tag, subtype } => {
                write!(f, "invalid subtype 0x{subtype:02X} for tag {tag:?}")
            }
            Self::SchemaMismatch { expected, actual } => {
                write!(f, "RPC schema mismatch: expected {expected}, got {actual}")
            }
            Self::InvalidAlignment { offset, align } => {
                write!(f, "RPC offset {offset} is not {align}-byte aligned")
            }
            Self::OutOfBounds { offset, len } => {
                write!(f, "RPC read out of bounds at offset {offset} (len {len})")
            }
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in KVRQ string"),
            Self::InvalidBool(v) => write!(f, "invalid boolean payload: {v}"),
            Self::InvalidStride { expected, actual } => {
                write!(
                    f,
                    "RPC array stride mismatch: expected {expected}, got {actual}"
                )
            }
            Self::ZeroStride => f.write_str("RPC array element stride cannot be zero"),
            Self::InvalidLimbCount { expected, actual } => {
                write!(
                    f,
                    "RPC integer limb count mismatch: expected {expected}, got {actual}"
                )
            }
            Self::TupleLengthMismatch { expected, actual } => {
                write!(
                    f,
                    "RPC tuple length mismatch: expected {expected}, got {actual}"
                )
            }
            Self::UnionVariantMismatch { actual_tag } => {
                write!(
                    f,
                    "RPC union slot tag 0x{actual_tag:02X} did not match any variant"
                )
            }
        }
    }
}

impl Error for RpcError {}

#[derive(Debug, Clone, Copy)]
pub struct RpcSlotArray<'a> {
    buf: &'a [u8],
    items_off: usize,
    len: u32,
}

impl RpcSlotArray<'_> {
    pub const fn len(&self) -> u32 {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entry_offset(&self, index: usize) -> Option<usize> {
        if index >= self.len as usize {
            return None;
        }
        Some(self.items_off + index * TaggedSlot::SIZE)
    }

    pub fn get(&self, index: usize) -> Option<TaggedSlot> {
        let off = self.entry_offset(index)?;
        let raw: [u8; TaggedSlot::SIZE] = self.buf[off..off + TaggedSlot::SIZE].try_into().ok()?;
        Some(TaggedSlot::from_le_bytes(raw))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RpcMap<'a> {
    buf: &'a [u8],
    entries_off: usize,
    len: u32,
}

impl RpcMap<'_> {
    pub const fn len(&self) -> u32 {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entry_offsets(&self, index: usize) -> Option<(usize, usize)> {
        if index >= self.len as usize {
            return None;
        }
        let key_off = self.entries_off + index * (TaggedSlot::SIZE * 2);
        Some((key_off, key_off + TaggedSlot::SIZE))
    }

    pub fn get(&self, index: usize) -> Option<(TaggedSlot, TaggedSlot)> {
        let (key_off, val_off) = self.entry_offsets(index)?;
        let key_raw: [u8; TaggedSlot::SIZE] = self.buf[key_off..key_off + TaggedSlot::SIZE]
            .try_into()
            .ok()?;
        let val_raw: [u8; TaggedSlot::SIZE] = self.buf[val_off..val_off + TaggedSlot::SIZE]
            .try_into()
            .ok()?;
        Some((
            TaggedSlot::from_le_bytes(key_raw),
            TaggedSlot::from_le_bytes(val_raw),
        ))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RpcRequest<'a> {
    buf: &'a [u8],
    wire_version: u16,
    arg_count: u16,
    build_hash: u32,
    rpc_id: u32,
}

impl<'a> RpcRequest<'a> {
    pub fn parse(buf: &'a [u8]) -> Result<Self, RpcError> {
        if buf.len() < KVRQ_HEADER_LEN {
            return Err(RpcError::Truncated);
        }
        if buf[0..4] != KVRQ_MAGIC {
            return Err(RpcError::InvalidMagic);
        }
        let wire_version = u16::from_le_bytes([buf[4], buf[5]]);
        if wire_version != WIRE_VERSION {
            return Err(RpcError::UnsupportedVersion(wire_version));
        }
        let arg_count = u16::from_le_bytes([buf[6], buf[7]]);
        let build_hash = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let rpc_id = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);

        let slots_end = KVRQ_HEADER_LEN
            .checked_add(usize::from(arg_count) * TaggedSlot::SIZE)
            .ok_or(RpcError::Truncated)?;
        if buf.len() < slots_end {
            return Err(RpcError::Truncated);
        }

        Ok(Self {
            buf,
            wire_version,
            arg_count,
            build_hash,
            rpc_id,
        })
    }

    pub const fn wire_version(&self) -> u16 {
        self.wire_version
    }

    pub const fn arg_count(&self) -> u16 {
        self.arg_count
    }

    pub const fn build_hash(&self) -> u32 {
        self.build_hash
    }

    pub const fn rpc_id(&self) -> u32 {
        self.rpc_id
    }

    pub const fn as_bytes(&self) -> &'a [u8] {
        self.buf
    }

    pub fn arg_slot_offset(&self, index: usize) -> Result<usize, RpcError> {
        if index >= usize::from(self.arg_count) {
            return Err(RpcError::ArgOutOfBounds {
                index,
                count: self.arg_count,
            });
        }
        Ok(KVRQ_HEADER_LEN + index * TaggedSlot::SIZE)
    }

    pub fn arg_slot(&self, index: usize) -> Result<TaggedSlot, RpcError> {
        let off = self.arg_slot_offset(index)?;
        self.read_slot_at(off)
    }

    pub fn read_slot_at(&self, offset: usize) -> Result<TaggedSlot, RpcError> {
        let bytes = self.read_slice(offset, TaggedSlot::SIZE)?;
        let raw: [u8; TaggedSlot::SIZE] = bytes
            .try_into()
            .map_err(|_| RpcError::OutOfBounds { offset, len: 8 })?;
        Ok(TaggedSlot::from_le_bytes(raw))
    }

    pub fn read_slice(&self, offset: usize, len: usize) -> Result<&'a [u8], RpcError> {
        let end = offset
            .checked_add(len)
            .ok_or(RpcError::OutOfBounds { offset, len })?;
        if end > self.buf.len() {
            return Err(RpcError::OutOfBounds { offset, len });
        }
        Ok(&self.buf[offset..end])
    }

    pub fn read_arena_u8(&self, offset: usize) -> Result<u8, RpcError> {
        let bytes = self.read_slice(offset, 1)?;
        Ok(bytes[0])
    }

    pub fn read_arena_u32(&self, offset: usize) -> Result<u32, RpcError> {
        Ok(u32::from_le_bytes(self.read_aligned_array::<4>(offset)?))
    }

    pub fn read_arena_i32(&self, offset: usize) -> Result<i32, RpcError> {
        Ok(i32::from_le_bytes(self.read_aligned_array::<4>(offset)?))
    }

    pub fn read_arena_i64(&self, offset: usize) -> Result<i64, RpcError> {
        Ok(i64::from_le_bytes(self.read_aligned_array::<8>(offset)?))
    }

    pub fn read_arena_f64(&self, offset: usize) -> Result<f64, RpcError> {
        Ok(f64::from_le_bytes(self.read_aligned_array::<8>(offset)?))
    }

    pub const fn is_null(slot: TaggedSlot) -> bool {
        slot.tag == Tag::NullOrUndefined.as_u8() && slot.subtype == 0
    }

    pub const fn is_undefined(slot: TaggedSlot) -> bool {
        slot.tag == Tag::NullOrUndefined.as_u8() && slot.subtype == 1
    }

    pub fn read_bool(&self, slot: TaggedSlot) -> Result<bool, RpcError> {
        expect_tag(slot, Tag::Bool)?;
        match slot.payload {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(RpcError::InvalidBool(other)),
        }
    }

    pub fn read_i32(&self, slot: TaggedSlot) -> Result<i32, RpcError> {
        expect_tag(slot, Tag::Int32OrUInt32)?;
        if slot.subtype != 0 {
            return Err(RpcError::InvalidSubtype {
                tag: Tag::Int32OrUInt32,
                subtype: slot.subtype,
            });
        }
        Ok(slot.payload.cast_signed())
    }

    pub fn read_u32(&self, slot: TaggedSlot) -> Result<u32, RpcError> {
        expect_tag(slot, Tag::Int32OrUInt32)?;
        if slot.subtype != 1 {
            return Err(RpcError::InvalidSubtype {
                tag: Tag::Int32OrUInt32,
                subtype: slot.subtype,
            });
        }
        Ok(slot.payload)
    }

    pub fn read_f64(&self, slot: TaggedSlot) -> Result<f64, RpcError> {
        if slot.tag == Tag::Int32OrUInt32.as_u8() {
            return match slot.subtype {
                0 => Ok(f64::from(slot.payload.cast_signed())),
                1 => Ok(f64::from(slot.payload)),
                other => Err(RpcError::InvalidSubtype {
                    tag: Tag::Int32OrUInt32,
                    subtype: other,
                }),
            };
        }
        expect_tag(slot, Tag::Float64)?;
        self.read_arena_f64(slot.payload as usize)
    }

    pub fn read_i64(&self, slot: TaggedSlot) -> Result<i64, RpcError> {
        expect_tag(slot, Tag::Int64OrBigInt)?;
        if slot.subtype != 0 {
            return Err(RpcError::InvalidSubtype {
                tag: Tag::Int64OrBigInt,
                subtype: slot.subtype,
            });
        }
        if slot.meta != 1 {
            return Err(RpcError::InvalidLimbCount {
                expected: 1,
                actual: slot.meta,
            });
        }
        self.read_arena_i64(slot.payload as usize)
    }

    pub fn read_timestamp(&self, slot: TaggedSlot) -> Result<i64, RpcError> {
        expect_tag(slot, Tag::Timestamp)?;
        self.read_arena_i64(slot.payload as usize)
    }

    pub fn read_str(&self, slot: TaggedSlot) -> Result<&'a str, RpcError> {
        expect_tag(slot, Tag::Utf8Str)?;
        if slot.meta == 0 {
            return Ok("");
        }
        let off = slot.payload as usize;
        if off < self.value_buf_start() {
            return Err(RpcError::OutOfBounds {
                offset: off,
                len: usize::from(slot.meta),
            });
        }
        let bytes = if slot.meta == STR_LEN_PREFIX_SENTINEL {
            self.read_len_prefixed_bytes(off)?
        } else {
            self.read_slice(off, usize::from(slot.meta))?
        };
        str::from_utf8(bytes).map_err(|_| RpcError::InvalidUtf8)
    }

    pub fn read_bytes(&self, slot: TaggedSlot) -> Result<&'a [u8], RpcError> {
        expect_tag(slot, Tag::Bytes)?;
        self.read_len_prefixed_bytes(slot.payload as usize)
    }

    pub fn read_array_raw(&self, slot: TaggedSlot) -> Result<(u16, u32, &'a [u8]), RpcError> {
        expect_tag(slot, Tag::Array)?;
        if slot.meta == 0 {
            return Err(RpcError::ZeroStride);
        }
        let (len, _, raw) =
            self.read_collection_header(slot.payload as usize, usize::from(slot.meta))?;
        Ok((slot.meta, len, raw))
    }

    pub fn read_slot_array(&self, slot: TaggedSlot) -> Result<RpcSlotArray<'a>, RpcError> {
        let (stride, len, _) = self.read_array_raw(slot)?;
        if stride != TaggedSlot::SIZE as u16 {
            return Err(RpcError::InvalidStride {
                expected: TaggedSlot::SIZE as u16,
                actual: stride,
            });
        }
        Ok(RpcSlotArray {
            buf: self.buf,
            items_off: (slot.payload as usize) + 8,
            len,
        })
    }

    pub fn read_tuple(
        &self,
        slot: TaggedSlot,
        expected_len: u32,
    ) -> Result<RpcSlotArray<'a>, RpcError> {
        let arr = self.read_slot_array(slot)?;
        if arr.len() != expected_len {
            return Err(RpcError::TupleLengthMismatch {
                expected: expected_len,
                actual: arr.len(),
            });
        }
        Ok(arr)
    }

    pub fn read_map(&self, slot: TaggedSlot) -> Result<RpcMap<'a>, RpcError> {
        expect_tag(slot, Tag::Map)?;
        let (len, entries_off, _) =
            self.read_collection_header(slot.payload as usize, TaggedSlot::SIZE * 2)?;
        Ok(RpcMap {
            buf: self.buf,
            entries_off,
            len,
        })
    }

    pub fn read_set(&self, slot: TaggedSlot) -> Result<RpcSlotArray<'a>, RpcError> {
        expect_tag(slot, Tag::Set)?;
        let (len, items_off, _) =
            self.read_collection_header(slot.payload as usize, TaggedSlot::SIZE)?;
        Ok(RpcSlotArray {
            buf: self.buf,
            items_off,
            len,
        })
    }

    pub fn read_struct_bytes(
        &self,
        slot: TaggedSlot,
        expected_schema_id: u16,
        byte_size: usize,
    ) -> Result<Option<&'a [u8]>, RpcError> {
        expect_tag(slot, Tag::Struct)?;
        if slot.meta != expected_schema_id {
            return Err(RpcError::SchemaMismatch {
                expected: expected_schema_id,
                actual: slot.meta,
            });
        }
        if slot.payload == 0 {
            return Ok(None);
        }
        let off = slot.payload as usize;
        if byte_size == 0 {
            if off < self.value_buf_start() || off > self.buf.len() {
                return Err(RpcError::OutOfBounds {
                    offset: off,
                    len: 0,
                });
            }
            if !off.is_multiple_of(8) {
                return Err(RpcError::InvalidAlignment {
                    offset: off,
                    align: 8,
                });
            }
            return Ok(Some(&self.buf[off..off]));
        }
        self.check_aligned(off, 8)?;
        let bytes = self.read_slice(off, byte_size)?;
        Ok(Some(bytes))
    }

    pub fn read_tagged_enum(
        &self,
        slot: TaggedSlot,
        expected_schema_id: u16,
    ) -> Result<(u8, u32), RpcError> {
        expect_tag(slot, Tag::TaggedEnum)?;
        if slot.meta != expected_schema_id {
            return Err(RpcError::SchemaMismatch {
                expected: expected_schema_id,
                actual: slot.meta,
            });
        }
        if slot.payload != 0 {
            self.check_aligned(slot.payload as usize, 8)?;
        }
        Ok((slot.subtype, slot.payload))
    }

    pub fn read_server_handle(&self, slot: TaggedSlot) -> Result<(HandleMode, &'a [u8]), RpcError> {
        expect_tag(slot, Tag::ServerHandle)?;
        let mode = HandleMode::from_u8(slot.subtype).ok_or(RpcError::InvalidSubtype {
            tag: Tag::ServerHandle,
            subtype: slot.subtype,
        })?;
        let sealed = self.read_len_prefixed_bytes(slot.payload as usize)?;
        Ok((mode, sealed))
    }

    pub const fn value_buf_start(&self) -> usize {
        KVRQ_HEADER_LEN + (self.arg_count as usize) * TaggedSlot::SIZE
    }

    fn read_aligned_array<const N: usize>(&self, offset: usize) -> Result<[u8; N], RpcError> {
        self.check_aligned(offset, N)?;
        let bytes = self.read_slice(offset, N)?;
        bytes
            .try_into()
            .map_err(|_| RpcError::OutOfBounds { offset, len: N })
    }

    fn read_len_prefixed_bytes(&self, offset: usize) -> Result<&'a [u8], RpcError> {
        let len = u32::from_le_bytes(self.read_aligned_array::<4>(offset)?) as usize;
        let data_off = offset
            .checked_add(4)
            .ok_or(RpcError::OutOfBounds { offset, len: 4 })?;
        self.read_slice(data_off, len)
    }

    fn read_collection_header(
        &self,
        offset: usize,
        item_stride: usize,
    ) -> Result<(u32, usize, &'a [u8]), RpcError> {
        let hdr = self.read_aligned_array::<8>(offset)?;
        let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let byte_len = (len as usize)
            .checked_mul(item_stride)
            .ok_or(RpcError::OutOfBounds {
                offset,
                len: usize::MAX,
            })?;
        let items_off = offset
            .checked_add(8)
            .ok_or(RpcError::OutOfBounds { offset, len: 8 })?;
        let raw = self.read_slice(items_off, byte_len)?;
        Ok((len, items_off, raw))
    }

    fn check_aligned(&self, offset: usize, align: usize) -> Result<(), RpcError> {
        if offset < self.value_buf_start() || offset >= self.buf.len() {
            return Err(RpcError::OutOfBounds { offset, len: align });
        }
        if !offset.is_multiple_of(align) {
            return Err(RpcError::InvalidAlignment { offset, align });
        }
        Ok(())
    }
}

const fn expect_tag(slot: TaggedSlot, expected: Tag) -> Result<(), RpcError> {
    if slot.tag != expected.as_u8() {
        return Err(RpcError::TagMismatch {
            expected,
            actual: slot.tag,
        });
    }
    Ok(())
}
