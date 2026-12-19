#[cfg(feature = "bytes")]
use bytes::Bytes;

pub const STREAM_CHUNK_HEADER_LEN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamChunkKind {
    HtmlShell = 0x01,
    KbpFrame = 0x02,
    AsyncHtmlSwap = 0x03,
    RpcValue = 0x04,
    BoundaryError = 0x05,
    StreamEnd = 0xFF,
}

impl StreamChunkKind {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(Self::HtmlShell),
            0x02 => Some(Self::KbpFrame),
            0x03 => Some(Self::AsyncHtmlSwap),
            0x04 => Some(Self::RpcValue),
            0x05 => Some(Self::BoundaryError),
            0xFF => Some(Self::StreamEnd),
            _ => None,
        }
    }
}

pub const fn padded_chunk_len(payload_len: usize) -> usize {
    (STREAM_CHUNK_HEADER_LEN + payload_len).next_multiple_of(8)
}

pub fn write_chunk(
    out: &mut Vec<u8>,
    kind: StreamChunkKind,
    flags: u8,
    frame_id: u16,
    payload: &[u8],
) {
    let payload_len = u32::try_from(payload.len()).expect("stream chunk payload exceeds u32::MAX");
    out.reserve(padded_chunk_len(payload.len()));
    out.push(kind.as_u8());
    out.push(flags);
    out.extend_from_slice(&frame_id.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(payload);

    let pad = (8 - (payload.len() & 7)) & 7;
    if pad > 0 {
        out.resize(out.len() + pad, 0);
    }
}

#[cfg(feature = "bytes")]
pub fn encode_chunk(kind: StreamChunkKind, flags: u8, frame_id: u16, payload: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(padded_chunk_len(payload.len()));
    write_chunk(&mut out, kind, flags, frame_id, payload);
    Bytes::from(out)
}

#[cfg(feature = "bytes")]
pub fn encode_rpc_value_stream(kbp_frame: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(padded_chunk_len(kbp_frame.len()) + STREAM_CHUNK_HEADER_LEN);
    write_chunk(&mut out, StreamChunkKind::RpcValue, 0, 0, kbp_frame);
    write_chunk(&mut out, StreamChunkKind::StreamEnd, 0, 0, &[]);
    Bytes::from(out)
}

#[cfg(feature = "bytes")]
pub fn encode_boundary_error(frame_id: u16, message: &str) -> Bytes {
    encode_chunk(
        StreamChunkKind::BoundaryError,
        0,
        frame_id,
        message.as_bytes(),
    )
}

#[cfg(feature = "bytes")]
pub fn encode_stream_end() -> Bytes {
    encode_chunk(StreamChunkKind::StreamEnd, 0, 0, &[])
}
