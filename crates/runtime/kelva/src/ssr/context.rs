use std::error::Error;
use std::fmt;
use std::mem;
use std::sync::Arc;

#[cfg(feature = "http")]
use bytes::Bytes;
#[cfg(feature = "http")]
use kelva_kbp::stream::{STREAM_CHUNK_HEADER_LEN, StreamChunkKind, padded_chunk_len, write_chunk};
use kelva_kbp::{
    ACTOR_HASH_LEN, HandleCodec, HandleError, HandleMode, KbpBuilder, TaggedSlot, format, pack_id,
};

use crate::ssr::helpers::{
    DynamicAttrValue, close_dynamic_tag, open_dynamic_tag, write_dynamic_attrs,
};
#[cfg(feature = "http")]
use crate::transport::SsrStreamBody;

const INITIAL_HTML_CAPACITY: usize = 4096;
#[cfg(feature = "http")]
const ZERO_PAD: [u8; 8] = [0u8; 8];

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrustedHtml(pub String);

impl TrustedHtml {
    pub fn new(html: impl Into<String>) -> Self {
        Self(html.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl From<String> for TrustedHtml {
    fn from(html: String) -> Self {
        Self(html)
    }
}

impl From<&str> for TrustedHtml {
    fn from(html: &str) -> Self {
        Self(html.to_owned())
    }
}

impl AsRef<str> for TrustedHtml {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TrustedHtml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsrHandleError {
    MissingCodec,
    Codec(HandleError),
}

impl fmt::Display for SsrHandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCodec => f.write_str("SsrContext has no HandleCodec configured"),
            Self::Codec(err) => err.fmt(f),
        }
    }
}

impl Error for SsrHandleError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::MissingCodec => None,
            Self::Codec(err) => Some(err),
        }
    }
}

impl From<HandleError> for SsrHandleError {
    fn from(err: HandleError) -> Self {
        Self::Codec(err)
    }
}

#[derive(Debug)]
struct SavedFrame {
    frame_id: u16,
    next_local_node_id: u16,
    sealed_handles_len: usize,
    kbp: KbpBuilder,
}

#[derive(Debug)]
pub struct SsrContext {
    pub html_buf: Vec<u8>,
    pub kbp: KbpBuilder,
    frame_id: u16,
    next_local_node_id: u16,
    frame_stack: Vec<SavedFrame>,
    finished_frames: Vec<(u16, KbpBuilder)>,
    sealed_handles: Vec<(HandleMode, Vec<u8>)>,
    handle_codec: Option<Arc<HandleCodec>>,
    actor_hash: [u8; ACTOR_HASH_LEN],
}

impl SsrContext {
    pub fn new(frame_id: u16, build_hash: u32) -> Self {
        Self {
            html_buf: Vec::with_capacity(INITIAL_HTML_CAPACITY),
            kbp: KbpBuilder::new(frame_id, build_hash),
            frame_id,
            next_local_node_id: 0,
            frame_stack: Vec::new(),
            finished_frames: Vec::new(),
            sealed_handles: Vec::new(),
            handle_codec: None,
            actor_hash: [0u8; ACTOR_HASH_LEN],
        }
    }

    pub fn with_handles(
        frame_id: u16,
        build_hash: u32,
        handle_codec: Arc<HandleCodec>,
        actor_hash: [u8; ACTOR_HASH_LEN],
    ) -> Self {
        let mut ctx = Self::new(frame_id, build_hash);
        ctx.handle_codec = Some(handle_codec);
        ctx.actor_hash = actor_hash;
        ctx
    }

    pub const fn frame_id(&self) -> u16 {
        self.frame_id
    }

    pub fn set_frame_id(&mut self, frame_id: u16) {
        if self.frame_id != frame_id {
            let build_hash = self.build_hash();
            self.frame_id = frame_id;
            self.next_local_node_id = 0;
            let mut kbp = KbpBuilder::new(frame_id, build_hash);
            for (mode, blob) in &self.sealed_handles {
                kbp.push_handle(*mode, blob);
            }
            self.kbp = kbp;
        }
    }

    pub fn with_frame<R>(&mut self, frame_id: u16, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.frame_id == frame_id {
            return f(self);
        }
        let build_hash = self.build_hash();
        let mut child_kbp = KbpBuilder::new(frame_id, build_hash);
        for (mode, blob) in &self.sealed_handles {
            child_kbp.push_handle(*mode, blob);
        }
        let prev = SavedFrame {
            frame_id: self.frame_id,
            next_local_node_id: self.next_local_node_id,
            sealed_handles_len: self.sealed_handles.len(),
            kbp: mem::replace(&mut self.kbp, child_kbp),
        };
        self.frame_id = frame_id;
        self.next_local_node_id = 0;
        self.frame_stack.push(prev);

        let result = f(self);

        let Some(restored) = self.frame_stack.pop() else {
            return result;
        };
        let child_id = self.frame_id;
        let child_kbp = mem::replace(&mut self.kbp, restored.kbp);
        self.frame_id = restored.frame_id;
        self.next_local_node_id = restored.next_local_node_id;
        self.sealed_handles.truncate(restored.sealed_handles_len);
        self.finished_frames.push((child_id, child_kbp));
        result
    }

    pub const fn build_hash(&self) -> u32 {
        self.kbp.build_hash()
    }

    pub const fn actor_hash(&self) -> &[u8; ACTOR_HASH_LEN] {
        &self.actor_hash
    }

    pub fn handle_codec(&self) -> Option<&HandleCodec> {
        self.handle_codec.as_deref()
    }

    pub fn set_actor_hash(&mut self, actor_hash: [u8; ACTOR_HASH_LEN]) {
        self.actor_hash = actor_hash;
    }

    pub fn set_handle_codec(&mut self, handle_codec: Arc<HandleCodec>) {
        self.handle_codec = Some(handle_codec);
    }

    pub fn next_node_id(&mut self) -> u32 {
        let local_id = self.next_local_node_id;
        self.next_local_node_id = self
            .next_local_node_id
            .checked_add(1)
            .expect("SSR node ID table exceeds u16::MAX");
        pack_id(self.frame_id, local_id)
    }

    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.html_buf.extend_from_slice(bytes);
    }

    pub fn write_str_raw(&mut self, s: &str) {
        self.html_buf.extend_from_slice(s.as_bytes());
    }

    pub fn write_base36_u32(&mut self, n: u32) {
        format::write_base36_u32(&mut self.html_buf, n);
    }

    pub fn write_u32(&mut self, n: u32) {
        format::write_u32(&mut self.html_buf, n);
    }

    pub fn write_i32(&mut self, n: i32) {
        format::write_i32(&mut self.html_buf, n);
    }

    pub fn write_i32_counted(&mut self, n: i32) -> u16 {
        format::write_i32(&mut self.html_buf, n) as u16
    }

    pub fn write_i64(&mut self, n: i64) {
        format::write_i64(&mut self.html_buf, n);
    }

    pub fn write_i64_counted(&mut self, n: i64) -> u16 {
        format::write_i64(&mut self.html_buf, n) as u16
    }

    pub fn write_f64(&mut self, n: f64) {
        format::write_f64(&mut self.html_buf, n);
    }

    pub fn write_f64_counted(&mut self, n: f64) -> u16 {
        format::write_f64(&mut self.html_buf, n) as u16
    }

    pub fn write_bool(&mut self, b: bool) {
        format::write_bool(&mut self.html_buf, b);
    }

    pub fn write_escaped(&mut self, s: &str) {
        format::write_escaped(&mut self.html_buf, s);
    }

    pub fn write_escaped_counted(&mut self, s: &str) -> u16 {
        let units = format::utf16_len(s);
        format::write_escaped(&mut self.html_buf, s);
        units
    }

    pub fn open_dynamic_tag(&mut self, raw_tag: &str) {
        open_dynamic_tag(self, raw_tag);
    }

    pub fn close_dynamic_tag(&mut self, raw_tag: &str) {
        close_dynamic_tag(self, raw_tag);
    }

    pub fn write_dynamic_attrs<'a, K, V, I>(&mut self, attrs: I)
    where
        I: IntoIterator<Item = (&'a K, &'a V)>,
        K: AsRef<str> + ?Sized + 'a,
        V: DynamicAttrValue + ?Sized + 'a,
    {
        write_dynamic_attrs(self, attrs);
    }

    pub fn register_handle_slot(&mut self, mode: HandleMode, sealed_blob: &[u8]) -> TaggedSlot {
        self.sealed_handles.push((mode, sealed_blob.to_vec()));
        self.kbp.push_handle(mode, sealed_blob)
    }

    pub fn seal_stateless_handle_for(
        &mut self,
        schema_id: u16,
        flags: u16,
        expires_unix: i64,
        actor_hash: &[u8; ACTOR_HASH_LEN],
        plaintext: &[u8],
    ) -> Result<TaggedSlot, SsrHandleError> {
        let codec = self
            .handle_codec
            .as_deref()
            .ok_or(SsrHandleError::MissingCodec)?;
        let blob = codec.seal_stateless(schema_id, flags, expires_unix, actor_hash, plaintext)?;
        Ok(self.register_handle_slot(HandleMode::Stateless, &blob))
    }

    pub fn take_html(&mut self) -> Vec<u8> {
        mem::take(&mut self.html_buf)
    }

    #[cfg(feature = "http")]
    pub fn take_html_bytes(&mut self) -> Bytes {
        Bytes::from(self.take_html())
    }

    fn drain_sorted_frames(&mut self) -> Vec<(u16, KbpBuilder)> {
        let build_hash = self.build_hash();
        let active_id = self.frame_id;
        let active_kbp = mem::replace(&mut self.kbp, KbpBuilder::new(active_id, build_hash));
        let mut frames = mem::take(&mut self.finished_frames);
        frames.push((active_id, active_kbp));
        frames.sort_by_key(|(fid, _)| *fid);
        frames
    }

    pub fn write_kbp_script_tag(&mut self) {
        let frames = self.drain_sorted_frames();
        for (fid, kbp) in frames {
            if kbp.is_empty() {
                continue;
            }
            self.write_raw(b"<script type=\"application/x-kelva-b85\" data-kv-delta=\"");
            self.write_u32(u32::from(fid));
            self.write_raw(b"\">");
            kbp.into_kelva_b85_into(&mut self.html_buf);
            self.write_raw(b"</script><!--/kv-->");
        }
    }

    #[cfg(feature = "http")]
    pub fn take_async_delta_html(&mut self, slot_id: u16) -> Bytes {
        self.take_async_delta_html_with_events(slot_id, "")
    }

    #[cfg(feature = "http")]
    pub fn take_async_delta_html_with_events(&mut self, slot_id: u16, events_csv: &str) -> Bytes {
        let body_html = mem::take(&mut self.html_buf);
        let frames = self.drain_sorted_frames();
        let mut out = Vec::with_capacity(body_html.len() + 160);
        for (fid, kbp) in frames {
            if kbp.is_empty() {
                continue;
            }
            out.extend_from_slice(b"<script type=\"application/x-kelva-b85\" data-kv-delta=\"");
            format::write_u32(&mut out, u32::from(fid));
            out.extend_from_slice(b"\">");
            kbp.into_kelva_b85_into(&mut out);
            out.extend_from_slice(b"</script>");
        }
        out.extend_from_slice(b"<template data-kv-replace=\"");
        format::write_u32(&mut out, u32::from(slot_id));
        if !events_csv.is_empty() {
            out.extend_from_slice(b"\" data-kv-ev=\"");
            format::write_escaped(&mut out, events_csv);
        }
        out.extend_from_slice(b"\">");
        out.extend_from_slice(&body_html);
        out.extend_from_slice(b"</template>");
        Bytes::from(out)
    }

    #[cfg(feature = "http")]
    pub fn take_stream_chunks(&mut self, include_stream_end: bool) -> Bytes {
        let html = mem::take(&mut self.html_buf);
        let shell_frame_id = self.frame_id;
        let frames: Vec<(u16, Vec<u8>)> = self
            .drain_sorted_frames()
            .into_iter()
            .map(|(fid, kbp)| (fid, kbp.into_bytes()))
            .collect();
        let frames_len: usize = frames
            .iter()
            .map(|(_, bytes)| padded_chunk_len(bytes.len()))
            .sum();
        let end_len = if include_stream_end {
            STREAM_CHUNK_HEADER_LEN
        } else {
            0
        };
        let mut out = Vec::with_capacity(padded_chunk_len(html.len()) + frames_len + end_len);
        write_chunk(
            &mut out,
            StreamChunkKind::HtmlShell,
            0,
            shell_frame_id,
            &html,
        );
        for (fid, kbp_frame) in &frames {
            write_chunk(&mut out, StreamChunkKind::KbpFrame, 0, *fid, kbp_frame);
        }
        if include_stream_end {
            write_chunk(&mut out, StreamChunkKind::StreamEnd, 0, 0, &[]);
        }
        Bytes::from(out)
    }

    #[cfg(feature = "http")]
    pub fn take_stream_body(&mut self, include_stream_end: bool) -> SsrStreamBody {
        let html = mem::take(&mut self.html_buf);
        let shell_frame_id = self.frame_id;
        let frames = self.drain_sorted_frames();
        let mut chunks = Vec::with_capacity(4 + frames.len() * 3);
        push_stream_chunk_parts(
            &mut chunks,
            StreamChunkKind::HtmlShell,
            0,
            shell_frame_id,
            Bytes::from(html),
        );
        for (fid, kbp) in frames {
            push_stream_chunk_parts(
                &mut chunks,
                StreamChunkKind::KbpFrame,
                0,
                fid,
                Bytes::from(kbp.into_bytes()),
            );
        }
        if include_stream_end {
            chunks.push(Bytes::copy_from_slice(&encode_chunk_header(
                StreamChunkKind::StreamEnd,
                0,
                0,
                0,
            )));
        }
        SsrStreamBody::from_chunks(chunks)
    }

    #[cfg(feature = "http")]
    pub fn take_async_delta_stream(&mut self, slot_id: u16) -> Bytes {
        let html = mem::take(&mut self.html_buf);
        let frames: Vec<(u16, Vec<u8>)> = self
            .drain_sorted_frames()
            .into_iter()
            .map(|(fid, kbp)| (fid, kbp.into_bytes()))
            .collect();
        let frames_len: usize = frames
            .iter()
            .map(|(_, bytes)| padded_chunk_len(bytes.len()))
            .sum();
        let mut out = Vec::with_capacity(padded_chunk_len(html.len()) + frames_len);
        write_chunk(&mut out, StreamChunkKind::AsyncHtmlSwap, 0, slot_id, &html);
        for (fid, kbp_frame) in &frames {
            write_chunk(&mut out, StreamChunkKind::KbpFrame, 0, *fid, kbp_frame);
        }
        Bytes::from(out)
    }
}

#[cfg(feature = "http")]
fn encode_chunk_header(kind: StreamChunkKind, flags: u8, frame_id: u16, len: usize) -> [u8; 8] {
    let payload_len = u32::try_from(len).expect("stream chunk payload exceeds u32::MAX");
    let fid = frame_id.to_le_bytes();
    let plen = payload_len.to_le_bytes();
    [
        kind.as_u8(),
        flags,
        fid[0],
        fid[1],
        plen[0],
        plen[1],
        plen[2],
        plen[3],
    ]
}

#[cfg(feature = "http")]
fn push_stream_chunk_parts(
    out: &mut Vec<Bytes>,
    kind: StreamChunkKind,
    flags: u8,
    frame_id: u16,
    payload: Bytes,
) {
    let len = payload.len();
    out.push(Bytes::copy_from_slice(&encode_chunk_header(
        kind, flags, frame_id, len,
    )));
    if !payload.is_empty() {
        out.push(payload);
    }
    let pad = (8 - (len & 7)) & 7;
    if pad > 0 {
        out.push(Bytes::from_static(&ZERO_PAD[..pad]));
    }
}
