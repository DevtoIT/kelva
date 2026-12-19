use std::mem;

use crate::b85;
use crate::slot::{
    BindingKind, FLAG_DELTA_FRAME, FLAG_LITTLE_ENDIAN, HEADER_LEN, HandleMode, KBP_MAGIC,
    LEXICAL_SCOPE_SENTINEL, STR_LEN_PREFIX_SENTINEL, TaggedSlot, WIRE_VERSION, pack_id, unpack_id,
};

const NO_BINDING: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
enum ScopeRecord {
    Component {
        parent_scope_id: u32,
        schema_id: u16,
        props_off: u32,
        sig_ids_start: u32,
        sig_ids_len: u16,
    },
    Lexical {
        parent_scope_id: u32,
        slots_start: u32,
        slots_len: u16,
    },
}

#[derive(Debug, Clone, Copy)]
struct BindingEntry {
    target_id: u32,
    kind: BindingKind,
    flags: u8,
    aux_u16: u16,
    str_or_part_u32: u32,
}

#[derive(Debug, Clone, Copy)]
struct BindingNode {
    entry: BindingEntry,
    next: u32,
}

#[derive(Debug, Clone, Copy)]
struct SignalEntry {
    val_slot: TaggedSlot,
    flags: u16,
    binding_count: u16,
    binding_head: u32,
    binding_tail: u32,
}

#[derive(Debug, Clone, Copy)]
struct ComputedEntry {
    target_sig_id: u32,
    fn_sym_off: u32,
    fn_sym_len: u16,
    deps_start: u32,
    deps_len: u16,
}

#[derive(Debug, Clone, Copy)]
struct TextRunEntry {
    node_id: u32,
    child_node_idx: u16,
    lens_start: u32,
    lens_len: u16,
}

#[derive(Debug, Clone, Copy)]
struct InternEntry {
    hash: u64,
    off: u32,
    len: u32,
}

#[derive(Debug, Clone, Default)]
struct StringInternTable {
    buckets: Vec<u32>,
    entries: Vec<InternEntry>,
}

impl StringInternTable {
    fn get(&self, pool: &[u8], bytes: &[u8], hash: u64, data_delta: usize) -> Option<u32> {
        if self.buckets.is_empty() {
            return None;
        }
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let idx = self.buckets[slot];
            if idx == 0 {
                return None;
            }
            let entry = self.entries[(idx - 1) as usize];
            if entry.hash == hash && entry.len as usize == bytes.len() {
                let start = (entry.off as usize) + data_delta;
                if pool.get(start..start + bytes.len()) == Some(bytes) {
                    return Some(entry.off);
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    fn insert(&mut self, off: u32, len: u32, hash: u64) {
        if (self.entries.len() + 1) * 10 >= self.buckets.len() * 7 {
            let next_cap = if self.buckets.is_empty() {
                16
            } else {
                self.buckets.len() * 2
            };
            self.rehash(next_cap);
        }
        let entry_idx = u32::try_from(self.entries.len() + 1)
            .expect("string intern table exceeds u32::MAX entries");
        self.entries.push(InternEntry { hash, off, len });
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        while self.buckets[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.buckets[slot] = entry_idx;
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut next = vec![0u32; new_cap];
        let mask = new_cap - 1;
        for (i, entry) in self.entries.iter().enumerate() {
            let mut slot = (entry.hash as usize) & mask;
            while next[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            next[slot] = (i + 1) as u32;
        }
        self.buckets = next;
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[derive(Debug, Clone)]
pub struct KbpBuilder {
    frame_id: u16,
    build_hash: u32,
    flags: u16,
    arena: Vec<u8>,
    string_pool: Vec<u8>,
    raw_string_map: StringInternTable,
    long_string_map: StringInternTable,
    scopes: Vec<ScopeRecord>,
    scope_sig_ids: Vec<u32>,
    scope_slots: Vec<TaggedSlot>,
    signals: Vec<SignalEntry>,
    bindings: Vec<BindingNode>,
    computed: Vec<ComputedEntry>,
    computed_dep_sig_ids: Vec<u32>,
    text_runs: Vec<TextRunEntry>,
    text_run_utf16_lens: Vec<u16>,
    handle_spans: Vec<(u32, u32)>,
    handle_bytes: Vec<u8>,
}

impl KbpBuilder {
    pub fn new(frame_id: u16, build_hash: u32) -> Self {
        let mut flags = FLAG_LITTLE_ENDIAN;
        if frame_id > 0 {
            flags |= FLAG_DELTA_FRAME;
        }
        Self {
            frame_id,
            build_hash,
            flags,
            arena: vec![0u8; HEADER_LEN],
            string_pool: Vec::new(),
            raw_string_map: StringInternTable::default(),
            long_string_map: StringInternTable::default(),
            scopes: Vec::new(),
            scope_sig_ids: Vec::new(),
            scope_slots: Vec::new(),
            signals: Vec::new(),
            bindings: Vec::new(),
            computed: Vec::new(),
            computed_dep_sig_ids: Vec::new(),
            text_runs: Vec::new(),
            text_run_utf16_lens: Vec::new(),
            handle_spans: Vec::new(),
            handle_bytes: Vec::new(),
        }
    }

    pub const fn frame_id(&self) -> u16 {
        self.frame_id
    }

    pub const fn build_hash(&self) -> u32 {
        self.build_hash
    }

    pub const fn flags(&self) -> u16 {
        self.flags
    }

    pub fn is_empty(&self) -> bool {
        self.scopes.is_empty()
            && self.signals.is_empty()
            && self.computed.is_empty()
            && self.bindings.is_empty()
            && self.text_runs.is_empty()
            && self.handle_spans.is_empty()
    }

    pub fn intern_raw_str(&mut self, s: &str) -> (u32, u16) {
        let len = u16::try_from(s.len()).expect("raw KBP string exceeds u16::MAX bytes");
        if s.is_empty() {
            return (0, 0);
        }
        let bytes = s.as_bytes();
        let hash = fnv1a_64(bytes);
        if let Some(off) = self.raw_string_map.get(&self.string_pool, bytes, hash, 0) {
            return (off, len);
        }
        let off = u32::try_from(self.string_pool.len()).expect("string pool exceeds u32::MAX");
        self.string_pool.extend_from_slice(bytes);
        self.raw_string_map.insert(off, u32::from(len), hash);
        (off, len)
    }

    pub fn intern_str(&mut self, s: &str) -> (u32, u16) {
        if s.len() < usize::from(STR_LEN_PREFIX_SENTINEL) {
            return self.intern_raw_str(s);
        }
        let bytes = s.as_bytes();
        let hash = fnv1a_64(bytes);
        if let Some(off) = self.long_string_map.get(&self.string_pool, bytes, hash, 4) {
            return (off, STR_LEN_PREFIX_SENTINEL);
        }
        align_up(&mut self.string_pool, 4);
        let off = u32::try_from(self.string_pool.len()).expect("string pool exceeds u32::MAX");
        let len = u32::try_from(bytes.len()).expect("string exceeds u32::MAX bytes");
        self.string_pool.extend_from_slice(&len.to_le_bytes());
        self.string_pool.extend_from_slice(bytes);
        self.long_string_map.insert(off, len, hash);
        (off, STR_LEN_PREFIX_SENTINEL)
    }

    pub fn encode_str(&mut self, s: &str) -> TaggedSlot {
        let (off, meta) = self.intern_str(s);
        TaggedSlot::utf8_str(meta, off)
    }

    pub fn encode_f64(&mut self, val: f64) -> TaggedSlot {
        let off = self.alloc_arena_aligned(8);
        self.arena.extend_from_slice(&val.to_le_bytes());
        TaggedSlot::f64_at(off)
    }

    pub fn encode_i64(&mut self, val: i64) -> TaggedSlot {
        let off = self.alloc_arena_aligned(8);
        self.arena.extend_from_slice(&val.to_le_bytes());
        TaggedSlot::i64_at(off)
    }

    pub fn encode_timestamp(&mut self, unix_millis: i64) -> TaggedSlot {
        let off = self.alloc_arena_aligned(8);
        self.arena.extend_from_slice(&unix_millis.to_le_bytes());
        TaggedSlot::timestamp_at(off)
    }

    pub fn encode_bytes(&mut self, data: &[u8]) -> TaggedSlot {
        let off = self.alloc_arena_aligned(4);
        let len = u32::try_from(data.len()).expect("bytes slice exceeds u32::MAX");
        self.arena.extend_from_slice(&len.to_le_bytes());
        self.arena.extend_from_slice(data);
        TaggedSlot::bytes_at(off)
    }

    pub fn encode_array(&mut self, items: &[TaggedSlot]) -> TaggedSlot {
        let off = self.write_collection_header(items.len(), "array exceeds u32::MAX elements");
        for &item in items {
            item.write_to(&mut self.arena);
        }
        TaggedSlot::array_at(TaggedSlot::SIZE as u16, off)
    }

    pub fn encode_tuple(&mut self, items: &[TaggedSlot]) -> TaggedSlot {
        self.encode_array(items)
    }

    pub fn encode_map(&mut self, entries: &[(TaggedSlot, TaggedSlot)]) -> TaggedSlot {
        let off = self.write_collection_header(entries.len(), "map exceeds u32::MAX entries");
        for &(key, val) in entries {
            key.write_to(&mut self.arena);
            val.write_to(&mut self.arena);
        }
        TaggedSlot::map_at(off)
    }

    pub fn encode_set(&mut self, items: &[TaggedSlot]) -> TaggedSlot {
        let off = self.write_collection_header(items.len(), "set exceeds u32::MAX elements");
        for &item in items {
            item.write_to(&mut self.arena);
        }
        TaggedSlot::set_at(off)
    }

    pub fn reserve_struct(&mut self, byte_size: usize) -> u32 {
        let off = self.alloc_arena_aligned(8);
        self.arena.resize(self.arena.len() + byte_size, 0);
        off
    }

    pub fn reserve_tagged_enum(
        &mut self,
        schema_id: u16,
        variant_idx: u8,
        payload_size: usize,
    ) -> (TaggedSlot, u32) {
        if payload_size == 0 {
            return (TaggedSlot::tagged_enum_at(schema_id, variant_idx, 0), 0);
        }
        let off = self.alloc_arena_aligned(8);
        self.arena.resize(self.arena.len() + payload_size, 0);
        (TaggedSlot::tagged_enum_at(schema_id, variant_idx, off), off)
    }

    pub fn write_arena_bytes(&mut self, off: u32, bytes: &[u8]) {
        let start = off as usize;
        let end = start + bytes.len();
        self.arena[start..end].copy_from_slice(bytes);
    }

    pub fn write_arena_u8(&mut self, off: u32, val: u8) {
        self.arena[off as usize] = val;
    }

    pub fn write_arena_u32(&mut self, off: u32, val: u32) {
        self.write_arena_bytes(off, &val.to_le_bytes());
    }

    pub fn write_arena_i32(&mut self, off: u32, val: i32) {
        self.write_arena_bytes(off, &val.to_le_bytes());
    }

    pub fn write_arena_i64(&mut self, off: u32, val: i64) {
        self.write_arena_bytes(off, &val.to_le_bytes());
    }

    pub fn write_arena_f64(&mut self, off: u32, val: f64) {
        self.write_arena_bytes(off, &val.to_le_bytes());
    }

    pub fn write_slot_at(&mut self, slot_addr: u32, slot: TaggedSlot) {
        self.write_arena_bytes(slot_addr, &slot.to_le_bytes());
    }

    pub fn push_handle_bytes(&mut self, sealed_blob: &[u8]) -> u32 {
        let idx = u32::try_from(self.handle_spans.len()).expect("handle table exceeds u32::MAX");
        let start = u32::try_from(self.handle_bytes.len()).expect("handle bytes exceed u32::MAX");
        let len = u32::try_from(sealed_blob.len()).expect("handle blob exceeds u32::MAX");
        self.handle_bytes.extend_from_slice(sealed_blob);
        self.handle_spans.push((start, len));
        idx
    }

    pub fn push_handle(&mut self, mode: HandleMode, sealed_blob: &[u8]) -> TaggedSlot {
        let idx = self.push_handle_bytes(sealed_blob);
        TaggedSlot::server_handle(mode.as_u8(), idx)
    }

    pub fn alloc_signal(&mut self, val_slot: TaggedSlot) -> u32 {
        self.alloc_signal_with_flags(val_slot, 0)
    }

    pub fn alloc_signal_with_flags(&mut self, val_slot: TaggedSlot, flags: u16) -> u32 {
        let local_id =
            u16::try_from(self.signals.len()).expect("KBP signal table exceeds u16::MAX");
        self.signals.push(SignalEntry {
            val_slot,
            flags,
            binding_count: 0,
            binding_head: NO_BINDING,
            binding_tail: NO_BINDING,
        });
        pack_id(self.frame_id, local_id)
    }

    pub fn alloc_i32_signal(&mut self, val: i32) -> u32 {
        self.alloc_signal(TaggedSlot::i32(val))
    }

    pub fn alloc_i64_signal(&mut self, val: i64) -> u32 {
        let slot = self.encode_i64(val);
        self.alloc_signal(slot)
    }

    pub fn alloc_f64_signal(&mut self, val: f64) -> u32 {
        let slot = self.encode_f64(val);
        self.alloc_signal(slot)
    }

    pub fn alloc_bool_signal(&mut self, val: bool) -> u32 {
        self.alloc_signal(TaggedSlot::bool(val))
    }

    pub fn alloc_str_signal(&mut self, val: &str) -> u32 {
        let slot = self.encode_str(val);
        self.alloc_signal(slot)
    }

    pub fn register_computed(&mut self, target_sig_id: u32, fn_sym: &str, dep_sig_ids: &[u32]) {
        let deps_len = u16::try_from(dep_sig_ids.len())
            .expect("KBP computed signal dependencies exceed u16::MAX");
        let deps_start = u32::try_from(self.computed_dep_sig_ids.len())
            .expect("KBP computed dependencies exceed u32::MAX");
        self.computed_dep_sig_ids.extend_from_slice(dep_sig_ids);
        let (fn_sym_off, fn_sym_len) = self.intern_raw_str(fn_sym);
        self.computed.push(ComputedEntry {
            target_sig_id,
            fn_sym_off,
            fn_sym_len,
            deps_start,
            deps_len,
        });
    }

    pub fn alloc_text_run(&mut self, node_id: u32, child_node_idx: u16, utf16_lens: &[u16]) -> u32 {
        let lens_len =
            u16::try_from(utf16_lens.len()).expect("KBP text run segments exceed u16::MAX");
        let lens_start = u32::try_from(self.text_run_utf16_lens.len())
            .expect("KBP text run segment pool exceeds u32::MAX");
        self.text_run_utf16_lens.extend_from_slice(utf16_lens);
        let run_id = u32::try_from(self.text_runs.len()).expect("text run table exceeds u32::MAX");
        self.text_runs.push(TextRunEntry {
            node_id,
            child_node_idx,
            lens_start,
            lens_len,
        });
        run_id
    }

    pub fn bind_dom_text_full(&mut self, sig_id: u32, node_id: u32) {
        self.push_binding(
            sig_id,
            BindingEntry {
                target_id: node_id,
                kind: BindingKind::TextFull,
                flags: 0,
                aux_u16: 0,
                str_or_part_u32: 0,
            },
        );
    }

    pub fn bind_dom_text_part(&mut self, sig_id: u32, run_id: u32, part_idx: u16) {
        self.push_binding(
            sig_id,
            BindingEntry {
                target_id: run_id,
                kind: BindingKind::TextPart,
                flags: 0,
                aux_u16: 0,
                str_or_part_u32: u32::from(part_idx),
            },
        );
    }

    pub fn bind_dom_attr(&mut self, sig_id: u32, node_id: u32, attr_name: &str) {
        self.bind_dom_named(sig_id, node_id, BindingKind::Attr, attr_name);
    }

    pub fn bind_dom_bool_attr(&mut self, sig_id: u32, node_id: u32, attr_name: &str) {
        self.bind_dom_named(sig_id, node_id, BindingKind::BoolAttr, attr_name);
    }

    pub fn bind_dom_class_toggle(&mut self, sig_id: u32, node_id: u32, class_name: &str) {
        self.bind_dom_named(sig_id, node_id, BindingKind::ClassToggle, class_name);
    }

    pub fn bind_dom_style_prop(&mut self, sig_id: u32, node_id: u32, prop_name: &str) {
        self.bind_dom_named(sig_id, node_id, BindingKind::StyleProp, prop_name);
    }

    pub fn bind_dom_structural_block(&mut self, sig_id: u32, anchor_node_id: u32, block_sym: &str) {
        self.bind_dom_named(
            sig_id,
            anchor_node_id,
            BindingKind::StructuralBlock,
            block_sym,
        );
    }

    pub fn encode_component_scope(
        &mut self,
        parent_scope_id: u32,
        schema_id: u16,
        props_off: u32,
        sig_ids: &[u32],
    ) -> u32 {
        assert_ne!(
            schema_id, LEXICAL_SCOPE_SENTINEL,
            "component scope schema_id cannot equal LEXICAL_SCOPE_SENTINEL"
        );
        let local_idx = u16::try_from(self.scopes.len()).expect("KBP scope table exceeds u16::MAX");
        let sig_ids_len =
            u16::try_from(sig_ids.len()).expect("KBP component scope signals exceed u16::MAX");
        let sig_ids_start = u32::try_from(self.scope_sig_ids.len())
            .expect("KBP component scope signal pool exceeds u32::MAX");
        self.scope_sig_ids.extend_from_slice(sig_ids);
        self.scopes.push(ScopeRecord::Component {
            parent_scope_id,
            schema_id,
            props_off,
            sig_ids_start,
            sig_ids_len,
        });
        pack_id(self.frame_id, local_idx)
    }

    pub fn encode_lexical_scope(&mut self, parent_scope_id: u32, slots: &[TaggedSlot]) -> u32 {
        let local_idx = u16::try_from(self.scopes.len()).expect("KBP scope table exceeds u16::MAX");
        let slots_len =
            u16::try_from(slots.len()).expect("KBP lexical scope slots exceed u16::MAX");
        let slots_start = u32::try_from(self.scope_slots.len())
            .expect("KBP lexical scope slot pool exceeds u32::MAX");
        self.scope_slots.extend_from_slice(slots);
        self.scopes.push(ScopeRecord::Lexical {
            parent_scope_id,
            slots_start,
            slots_len,
        });
        pack_id(self.frame_id, local_idx)
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        let mut out = mem::take(&mut self.arena);
        out.reserve(self.estimated_sections_len());
        let header = self.write_sections_with_base(0, &mut out);
        out[0x00..HEADER_LEN].copy_from_slice(&header);
        out
    }

    pub fn finish(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.arena.len() + self.estimated_sections_len());
        out.extend_from_slice(&self.arena);
        let header = self.write_sections_with_base(0, &mut out);
        out[0x00..HEADER_LEN].copy_from_slice(&header);
        out
    }

    pub fn write_kelva_b85_into(&self, out: &mut Vec<u8>) {
        let mut sections = Vec::with_capacity(self.estimated_sections_len());
        let header = self.write_sections_with_base(self.arena.len(), &mut sections);
        let arena_body = &self.arena[HEADER_LEN..];
        let total_len = HEADER_LEN + arena_body.len() + sections.len();
        out.reserve(b85::encoded_len(total_len));

        b85::encode_into(&header, out);
        let rem = arena_body.len() % 4;
        let split = arena_body.len() - rem;
        b85::encode_into(&arena_body[..split], out);
        if rem == 0 {
            b85::encode_into(&sections, out);
        } else {
            let take = 4 - rem;
            let mut bridge = [0u8; 4];
            bridge[..rem].copy_from_slice(&arena_body[split..]);
            bridge[rem..].copy_from_slice(&sections[..take]);
            b85::encode_into(&bridge, out);
            b85::encode_into(&sections[take..], out);
        }
    }

    pub fn into_kelva_b85_into(self, out: &mut Vec<u8>) {
        let frame = self.into_bytes();
        b85::encode_into(&frame, out);
    }

    fn estimated_sections_len(&self) -> usize {
        let mut len = 8usize;
        if !self.scopes.is_empty() {
            len += 16
                + self.scopes.len() * 24
                + self.scope_sig_ids.len() * 4
                + self.scope_slots.len() * TaggedSlot::SIZE;
        }
        if !self.signals.is_empty() {
            len += 16 + self.signals.len() * (TaggedSlot::SIZE + 8);
        }
        if !self.computed.is_empty() {
            len += 16 + self.computed.len() * 12 + self.computed_dep_sig_ids.len() * 4;
        }
        if !self.bindings.is_empty() {
            len += 16 + self.bindings.len() * 12;
        }
        if !self.text_runs.is_empty() {
            len += 16 + self.text_runs.len() * 16 + self.text_run_utf16_lens.len() * 2;
        }
        if !self.string_pool.is_empty() {
            len += 8 + self.string_pool.len();
        }
        if !self.handle_spans.is_empty() {
            len += 16 + self.handle_spans.len() * 8 + self.handle_bytes.len();
        }
        len
    }

    fn alloc_arena_aligned(&mut self, align: usize) -> u32 {
        align_up(&mut self.arena, align);
        u32::try_from(self.arena.len()).expect("value arena exceeds u32::MAX")
    }

    fn write_collection_header(&mut self, len: usize, overflow_msg: &str) -> u32 {
        let off = self.alloc_arena_aligned(8);
        let len = u32::try_from(len).expect(overflow_msg);
        self.arena.extend_from_slice(&len.to_le_bytes());
        self.arena.extend_from_slice(&0u32.to_le_bytes());
        off
    }

    fn bind_dom_named(&mut self, sig_id: u32, target_id: u32, kind: BindingKind, name: &str) {
        let (str_off, str_len) = self.intern_raw_str(name);
        self.push_binding(
            sig_id,
            BindingEntry {
                target_id,
                kind,
                flags: 0,
                aux_u16: str_len,
                str_or_part_u32: str_off,
            },
        );
    }

    fn push_binding(&mut self, sig_id: u32, entry: BindingEntry) {
        let (frame_id, local_id) = unpack_id(sig_id);
        if frame_id != self.frame_id {
            return;
        }
        let Some(sig) = self.signals.get_mut(usize::from(local_id)) else {
            return;
        };
        assert!(
            sig.binding_count < u16::MAX,
            "KBP signal bindings exceed u16::MAX"
        );
        let node_idx =
            u32::try_from(self.bindings.len()).expect("KBP binding table exceeds u32::MAX");
        self.bindings.push(BindingNode {
            entry,
            next: NO_BINDING,
        });
        if sig.binding_tail == NO_BINDING {
            sig.binding_head = node_idx;
            sig.binding_tail = node_idx;
        } else {
            let prev_tail = sig.binding_tail as usize;
            self.bindings[prev_tail].next = node_idx;
            sig.binding_tail = node_idx;
        }
        sig.binding_count += 1;
    }

    fn write_sections_with_base(&self, base_offset: usize, out: &mut Vec<u8>) -> [u8; HEADER_LEN] {
        let scope_table_off = write_scope_table(
            &self.scopes,
            &self.scope_sig_ids,
            &self.scope_slots,
            base_offset,
            out,
        );
        let signal_table_off = write_signal_table(&self.signals, base_offset, out);
        let computed_table_off =
            write_computed_table(&self.computed, &self.computed_dep_sig_ids, base_offset, out);
        let binding_table_off =
            write_binding_table(&self.signals, &self.bindings, base_offset, out);
        let text_run_table_off =
            write_text_run_table(&self.text_runs, &self.text_run_utf16_lens, base_offset, out);
        let string_pool_off = write_string_pool(&self.string_pool, base_offset, out);
        let handle_table_off =
            write_handle_table(&self.handle_spans, &self.handle_bytes, base_offset, out);

        align_up_with_base(out, base_offset, 8);
        let total_len =
            u32::try_from(base_offset + out.len()).expect("KBP frame exceeds u32::MAX bytes");

        let mut header = [0u8; HEADER_LEN];
        header[0x00..0x04].copy_from_slice(&KBP_MAGIC);
        header[0x04..0x06].copy_from_slice(&WIRE_VERSION.to_le_bytes());
        header[0x06..0x08].copy_from_slice(&self.flags.to_le_bytes());
        header[0x08..0x0C].copy_from_slice(&self.build_hash.to_le_bytes());
        header[0x0C..0x0E].copy_from_slice(&self.frame_id.to_le_bytes());
        header[0x0E..0x10].copy_from_slice(&0u16.to_le_bytes());
        header[0x10..0x14].copy_from_slice(&scope_table_off.to_le_bytes());
        header[0x14..0x18].copy_from_slice(&signal_table_off.to_le_bytes());
        header[0x18..0x1C].copy_from_slice(&computed_table_off.to_le_bytes());
        header[0x1C..0x20].copy_from_slice(&binding_table_off.to_le_bytes());
        header[0x20..0x24].copy_from_slice(&text_run_table_off.to_le_bytes());
        header[0x24..0x28].copy_from_slice(&string_pool_off.to_le_bytes());
        header[0x28..0x2C].copy_from_slice(&handle_table_off.to_le_bytes());
        header[0x2C..0x30].copy_from_slice(&total_len.to_le_bytes());
        header
    }
}

fn begin_table(count: usize, name: &str, base_offset: usize, out: &mut Vec<u8>) -> Option<usize> {
    if count == 0 {
        return None;
    }
    align_up_with_base(out, base_offset, 8);
    let table_buf_off = out.len();
    let count = u32::try_from(count).unwrap_or_else(|_| panic!("{name} table exceeds u32::MAX"));
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    Some(table_buf_off)
}

fn write_scope_table(
    scopes: &[ScopeRecord],
    scope_sig_ids: &[u32],
    scope_slots: &[TaggedSlot],
    base_offset: usize,
    out: &mut Vec<u8>,
) -> u32 {
    let Some(table_buf_off) = begin_table(scopes.len(), "scope", base_offset, out) else {
        return 0;
    };

    let dir_start = out.len();
    out.resize(dir_start + scopes.len() * 4, 0);
    align_up_with_base(out, base_offset, 8);

    for (idx, scope) in scopes.iter().enumerate() {
        align_up_with_base(out, base_offset, 8);
        let rel_off =
            u32::try_from(out.len() - table_buf_off).expect("scope offset exceeds u32::MAX");
        let dir_pos = dir_start + idx * 4;
        out[dir_pos..dir_pos + 4].copy_from_slice(&rel_off.to_le_bytes());

        match *scope {
            ScopeRecord::Component {
                parent_scope_id,
                schema_id,
                props_off,
                sig_ids_start,
                sig_ids_len,
            } => {
                let start = sig_ids_start as usize;
                let sig_ids = &scope_sig_ids[start..start + usize::from(sig_ids_len)];
                out.extend_from_slice(&parent_scope_id.to_le_bytes());
                out.extend_from_slice(&schema_id.to_le_bytes());
                out.extend_from_slice(&sig_ids_len.to_le_bytes());
                out.extend_from_slice(&props_off.to_le_bytes());
                for &sig_id in sig_ids {
                    out.extend_from_slice(&sig_id.to_le_bytes());
                }
                align_up_with_base(out, base_offset, 8);
            }
            ScopeRecord::Lexical {
                parent_scope_id,
                slots_start,
                slots_len,
            } => {
                let start = slots_start as usize;
                let slots = &scope_slots[start..start + usize::from(slots_len)];
                out.extend_from_slice(&parent_scope_id.to_le_bytes());
                out.extend_from_slice(&LEXICAL_SCOPE_SENTINEL.to_le_bytes());
                out.extend_from_slice(&slots_len.to_le_bytes());
                for &slot in slots {
                    slot.write_to(out);
                }
            }
        }
    }

    u32::try_from(base_offset + table_buf_off).expect("scope table offset exceeds u32::MAX")
}

fn write_signal_table(signals: &[SignalEntry], base_offset: usize, out: &mut Vec<u8>) -> u32 {
    let Some(table_buf_off) = begin_table(signals.len(), "signal", base_offset, out) else {
        return 0;
    };

    let mut binding_cursor: u32 = 0;
    for sig in signals {
        let binding_count = sig.binding_count;
        let binding_start_idx = if binding_count == 0 {
            0
        } else {
            binding_cursor
        };
        sig.val_slot.write_to(out);
        out.extend_from_slice(&binding_start_idx.to_le_bytes());
        out.extend_from_slice(&binding_count.to_le_bytes());
        out.extend_from_slice(&sig.flags.to_le_bytes());
        binding_cursor = binding_cursor
            .checked_add(u32::from(binding_count))
            .expect("total binding count exceeds u32::MAX");
    }

    u32::try_from(base_offset + table_buf_off).expect("signal table offset exceeds u32::MAX")
}

fn write_computed_table(
    computed: &[ComputedEntry],
    computed_dep_sig_ids: &[u32],
    base_offset: usize,
    out: &mut Vec<u8>,
) -> u32 {
    let Some(table_buf_off) = begin_table(computed.len(), "computed", base_offset, out) else {
        return 0;
    };

    for entry in computed {
        let start = entry.deps_start as usize;
        let dep_sig_ids = &computed_dep_sig_ids[start..start + usize::from(entry.deps_len)];
        out.extend_from_slice(&entry.target_sig_id.to_le_bytes());
        out.extend_from_slice(&entry.fn_sym_off.to_le_bytes());
        out.extend_from_slice(&entry.fn_sym_len.to_le_bytes());
        out.extend_from_slice(&entry.deps_len.to_le_bytes());
        for &dep_id in dep_sig_ids {
            out.extend_from_slice(&dep_id.to_le_bytes());
        }
    }

    u32::try_from(base_offset + table_buf_off).expect("computed table offset exceeds u32::MAX")
}

fn write_binding_table(
    signals: &[SignalEntry],
    bindings: &[BindingNode],
    base_offset: usize,
    out: &mut Vec<u8>,
) -> u32 {
    let Some(table_buf_off) = begin_table(bindings.len(), "binding", base_offset, out) else {
        return 0;
    };

    for sig in signals {
        let mut cur = sig.binding_head;
        while cur != NO_BINDING {
            let node = bindings[cur as usize];
            let b = node.entry;
            out.extend_from_slice(&b.target_id.to_le_bytes());
            out.push(b.kind.as_u8());
            out.push(b.flags);
            out.extend_from_slice(&b.aux_u16.to_le_bytes());
            out.extend_from_slice(&b.str_or_part_u32.to_le_bytes());
            cur = node.next;
        }
    }

    u32::try_from(base_offset + table_buf_off).expect("binding table offset exceeds u32::MAX")
}

fn write_text_run_table(
    text_runs: &[TextRunEntry],
    text_run_utf16_lens: &[u16],
    base_offset: usize,
    out: &mut Vec<u8>,
) -> u32 {
    let Some(table_buf_off) = begin_table(text_runs.len(), "text run", base_offset, out) else {
        return 0;
    };

    let dir_start = out.len();
    out.resize(dir_start + text_runs.len() * 4, 0);

    for (idx, run) in text_runs.iter().enumerate() {
        align_up_with_base(out, base_offset, 4);
        let rel_off =
            u32::try_from(out.len() - table_buf_off).expect("text run offset exceeds u32::MAX");
        let dir_pos = dir_start + idx * 4;
        out[dir_pos..dir_pos + 4].copy_from_slice(&rel_off.to_le_bytes());

        let start = run.lens_start as usize;
        let utf16_lens = &text_run_utf16_lens[start..start + usize::from(run.lens_len)];
        out.extend_from_slice(&run.node_id.to_le_bytes());
        out.extend_from_slice(&run.child_node_idx.to_le_bytes());
        out.extend_from_slice(&run.lens_len.to_le_bytes());
        for &seg_len in utf16_lens {
            out.extend_from_slice(&seg_len.to_le_bytes());
        }
    }

    u32::try_from(base_offset + table_buf_off).expect("text run table offset exceeds u32::MAX")
}

fn write_string_pool(string_pool: &[u8], base_offset: usize, out: &mut Vec<u8>) -> u32 {
    if string_pool.is_empty() {
        return 0;
    }
    align_up_with_base(out, base_offset, 8);
    let pool_off = base_offset + out.len();
    out.extend_from_slice(string_pool);
    u32::try_from(pool_off).expect("string pool offset exceeds u32::MAX")
}

fn write_handle_table(
    handle_spans: &[(u32, u32)],
    handle_bytes: &[u8],
    base_offset: usize,
    out: &mut Vec<u8>,
) -> u32 {
    let Some(table_buf_off) = begin_table(handle_spans.len(), "handle", base_offset, out) else {
        return 0;
    };

    let dir_start = out.len();
    out.resize(dir_start + handle_spans.len() * 8, 0);

    for (idx, &(start, len)) in handle_spans.iter().enumerate() {
        let rel_off =
            u32::try_from(out.len() - table_buf_off).expect("handle offset exceeds u32::MAX");
        let entry_pos = dir_start + idx * 8;
        out[entry_pos..entry_pos + 4].copy_from_slice(&rel_off.to_le_bytes());
        out[entry_pos + 4..entry_pos + 8].copy_from_slice(&len.to_le_bytes());
        let start = start as usize;
        out.extend_from_slice(&handle_bytes[start..start + (len as usize)]);
    }

    u32::try_from(base_offset + table_buf_off).expect("handle table offset exceeds u32::MAX")
}

fn align_up(buf: &mut Vec<u8>, align: usize) {
    align_up_with_base(buf, 0, align);
}

fn align_up_with_base(buf: &mut Vec<u8>, base_offset: usize, align: usize) {
    let rem = (base_offset + buf.len()) % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}
