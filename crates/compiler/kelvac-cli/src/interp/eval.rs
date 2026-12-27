use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;

use kelva_kbp::format::{format_fixed, write_base36_u32, write_f64};
use kelva_kbp::{KbpBuilder, NO_PARENT_SCOPE, TaggedSlot, pack_id};
use kelvac_ir::wire::{ATTR_LAYOUT, ATTR_SLOT, ATTR_VIEW, is_void_html_element};
use kelvac_ir::{
    BinOpKind, IrBindTarget, IrExpr, IrPureStmt, IrType, LocalId, NodeSlotId, ScopeSlotId,
    SigSlotId, SsrInstr, SsrIrModule, TextRunSlotId, TextSegLen, UnaryOpKind, utf16_code_units,
    write_escaped_html,
};

use super::builtins::{eval_builtin, utf16_index_str, values_equal};
use super::{InterpError, InterpOutput, IrValue, encode_b85, kbp};

const MAX_RECURSION_DEPTH: usize = 64;
const MAX_LOOP_ITERATIONS: usize = 100_000;

pub(super) type ExtraKbpFrame = (u16, Vec<u8>);

pub(super) const fn kind_name(val: &IrValue) -> &'static str {
    match val {
        IrValue::Null => "Null",
        IrValue::Bool(_) => "Bool",
        IrValue::I32(_) => "I32",
        IrValue::I64(_) => "I64",
        IrValue::F64(_) => "F64",
        IrValue::Str(_) => "Str",
        IrValue::Bytes(_) => "Bytes",
        IrValue::Timestamp(_) => "Timestamp",
        IrValue::List(_) => "List",
        IrValue::Map(_) => "Map",
        IrValue::Set(_) => "Set",
        IrValue::Tuple(_) => "Tuple",
        IrValue::Struct { .. } => "Struct",
        IrValue::Enum { .. } => "Enum",
        IrValue::Handle { .. } => "Handle",
    }
}

pub(super) fn is_truthy(val: &IrValue) -> bool {
    match val {
        IrValue::Null => false,
        IrValue::Bool(b) => *b,
        IrValue::I32(n) => *n != 0,
        IrValue::I64(n) | IrValue::Timestamp(n) => *n != 0,
        IrValue::F64(n) => *n != 0.0 && !n.is_nan(),
        IrValue::Str(s) => !s.is_empty(),
        _ => true,
    }
}

pub(super) fn as_bool(val: &IrValue) -> Result<bool, InterpError> {
    match val {
        IrValue::Bool(b) => Ok(*b),
        other => Err(InterpError::TypeMismatch {
            expected: "Bool",
            got: kind_name(other),
        }),
    }
}

pub(super) fn as_f64(val: &IrValue) -> Result<f64, InterpError> {
    match val {
        IrValue::F64(v) => Ok(*v),
        IrValue::I32(v) => Ok(f64::from(*v)),
        IrValue::I64(v) | IrValue::Timestamp(v) => Ok(*v as f64),
        other => Err(InterpError::TypeMismatch {
            expected: "number",
            got: kind_name(other),
        }),
    }
}

pub(super) fn as_i32(val: &IrValue) -> Result<i32, InterpError> {
    match val {
        IrValue::I32(v) => Ok(*v),
        IrValue::I64(v) | IrValue::Timestamp(v) => Ok(*v as i32),
        IrValue::F64(v) => Ok(*v as i32),
        other => Err(InterpError::TypeMismatch {
            expected: "I32",
            got: kind_name(other),
        }),
    }
}

pub(super) fn as_i64(val: &IrValue) -> Result<i64, InterpError> {
    match val {
        IrValue::I64(v) | IrValue::Timestamp(v) => Ok(*v),
        IrValue::I32(v) => Ok(i64::from(*v)),
        IrValue::F64(v) => Ok(*v as i64),
        other => Err(InterpError::TypeMismatch {
            expected: "I64",
            got: kind_name(other),
        }),
    }
}

pub(super) fn format_display(val: &IrValue) -> String {
    match val {
        IrValue::Null => String::new(),
        IrValue::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        IrValue::I32(v) => v.to_string(),
        IrValue::I64(v) | IrValue::Timestamp(v) => v.to_string(),
        IrValue::F64(v) => {
            let mut buf = Vec::new();
            write_f64(&mut buf, *v);
            String::from_utf8(buf).expect("write_f64 writes valid ASCII")
        }
        IrValue::Str(s) => s.clone(),
        IrValue::Bytes(b) => format!("Uint8Array({})", b.len()),
        IrValue::List(v) => format!("Array({})", v.len()),
        IrValue::Map(v) => format!("Map({})", v.len()),
        IrValue::Set(v) => format!("Set({})", v.len()),
        IrValue::Tuple(v) => format!("Tuple({})", v.len()),
        IrValue::Struct { schema_id, .. } => format!("Struct({schema_id})"),
        IrValue::Enum { variant, .. } => variant.clone(),
        IrValue::Handle { .. } => "[ServerHandle]".to_owned(),
    }
}

struct FrameEnv<'a> {
    props: &'a IrValue,
    locals: HashMap<LocalId, IrValue>,
    nodes: HashMap<NodeSlotId, u32>,
    signals: HashMap<SigSlotId, u32>,
    scopes: HashMap<ScopeSlotId, u32>,
    text_runs: HashMap<TextRunSlotId, u32>,
    prop_sigs: HashMap<u16, u32>,
    handlers: HashMap<String, (String, u32, Option<u32>, u8)>,
}

impl FrameEnv<'_> {
    fn local(&self, id: LocalId) -> Result<&IrValue, InterpError> {
        self.locals.get(&id).ok_or(InterpError::MissingLocal(id))
    }

    fn node(&self, id: NodeSlotId) -> Result<u32, InterpError> {
        self.nodes
            .get(&id)
            .copied()
            .ok_or(InterpError::MissingNodeSlot(id))
    }

    fn signal(&self, id: SigSlotId) -> Result<u32, InterpError> {
        self.signals
            .get(&id)
            .copied()
            .ok_or(InterpError::MissingSigSlot(id))
    }

    fn scope(&self, id: ScopeSlotId) -> Result<u32, InterpError> {
        self.scopes
            .get(&id)
            .copied()
            .ok_or(InterpError::MissingScopeSlot(id))
    }

    fn text_run(&self, id: TextRunSlotId) -> Result<u32, InterpError> {
        self.text_runs
            .get(&id)
            .copied()
            .ok_or(InterpError::MissingTextRunSlot(id))
    }
}

pub(super) type SlotCallback<'state, 'cb> =
    dyn FnMut(&mut RenderState<'state>, Option<&str>) -> Result<bool, InterpError> + 'cb;

pub(super) struct RenderState<'a> {
    pub(super) module: &'a SsrIrModule,
    pub(super) html: Vec<u8>,
    pub(super) kbp: KbpBuilder,
    pub(super) frame_id: u16,
    pub(super) base_async_frame_id: u16,
    pub(super) async_slot_props: Option<&'a BTreeMap<u16, IrValue>>,
    pub(super) extra_frames: Vec<(u16, Vec<u8>)>,
    pub(super) next_local_node_id: u16,
    pub(super) depth: usize,
}

impl<'a> RenderState<'a> {
    pub(super) fn finish(self) -> InterpOutput {
        let build_hash = self.module.build_hash;
        let (html, frame, _) = self.finish_with_extra_frames();
        InterpOutput {
            html,
            b85_kbp: encode_b85(&frame),
            build_hash,
        }
    }

    pub(super) fn finish_raw(self) -> (String, Vec<u8>) {
        let (html, frame, _) = self.finish_with_extra_frames();
        (html, frame)
    }

    pub(super) fn finish_with_extra_frames(self) -> (String, Vec<u8>, Vec<ExtraKbpFrame>) {
        let html = String::from_utf8_lossy(&self.html).into_owned();
        let kbp_frame = self.kbp.into_bytes();
        (html, kbp_frame, self.extra_frames)
    }

    fn next_node_id(&mut self) -> u32 {
        let local_id = self.next_local_node_id;
        self.next_local_node_id = self.next_local_node_id.saturating_add(1);
        pack_id(self.frame_id, local_id)
    }

    pub(super) fn eval_component_with_slot(
        &mut self,
        comp_idx: u32,
        props: &IrValue,
        slot: &mut Option<&mut SlotCallback<'a, '_>>,
    ) -> Result<(), InterpError> {
        self.eval_component_full(comp_idx, props, slot, HashMap::new(), HashMap::new())
    }

    fn eval_component_full(
        &mut self,
        comp_idx: u32,
        props: &IrValue,
        slot: &mut Option<&mut SlotCallback<'a, '_>>,
        prop_sigs: HashMap<u16, u32>,
        handlers: HashMap<String, (String, u32, Option<u32>, u8)>,
    ) -> Result<(), InterpError> {
        if self.depth >= MAX_RECURSION_DEPTH {
            return Err(InterpError::MaxRecursionDepthExceeded);
        }
        let comp = self
            .module
            .components
            .get(comp_idx as usize)
            .ok_or(InterpError::ComponentIndexOutOfBounds(comp_idx))?;

        self.depth += 1;
        let mut env = FrameEnv {
            props,
            locals: HashMap::new(),
            nodes: HashMap::new(),
            signals: HashMap::new(),
            scopes: HashMap::new(),
            text_runs: HashMap::new(),
            prop_sigs,
            handlers,
        };
        let res = self.eval_instrs(&comp.body, &mut env, slot);
        self.depth -= 1;
        res
    }

    pub(super) fn eval_layout_chain(
        &mut self,
        layouts: &[(u32, &IrValue)],
        leaf_idx: u32,
        leaf_props: &IrValue,
        wrap_view_root: bool,
        layout_key: Option<&str>,
    ) -> Result<(), InterpError> {
        if let Some(((layout_idx, layout_props), rest)) = layouts.split_first() {
            let comp = self
                .module
                .components
                .get(*layout_idx as usize)
                .ok_or(InterpError::ComponentIndexOutOfBounds(*layout_idx))?;
            if comp.has_slot {
                let mut render_inner = |state: &mut Self, name: Option<&str>| {
                    if name.is_none() {
                        state.eval_layout_chain(
                            rest,
                            leaf_idx,
                            leaf_props,
                            wrap_view_root,
                            layout_key,
                        )?;
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                };
                let mut slot_ref: Option<&mut SlotCallback<'a, '_>> = Some(&mut render_inner);
                self.eval_component_with_slot(*layout_idx, layout_props, &mut slot_ref)
            } else {
                self.eval_component_with_slot(*layout_idx, layout_props, &mut None)?;
                self.eval_layout_chain(rest, leaf_idx, leaf_props, wrap_view_root, layout_key)
            }
        } else {
            if wrap_view_root {
                let _ = write!(
                    self.html,
                    "<div {ATTR_VIEW}=\"1\" style=\"display:contents\""
                );
                if let Some(key) = layout_key.filter(|k| !k.is_empty()) {
                    let _ = write!(self.html, " {ATTR_LAYOUT}=\"");
                    write_escaped_html(&mut self.html, key);
                    self.html.push(b'"');
                }
                self.html.push(b'>');
            }
            self.eval_component_with_slot(leaf_idx, leaf_props, &mut None)?;
            if wrap_view_root {
                self.html.extend_from_slice(b"</div>");
            }
            Ok(())
        }
    }

    fn eval_instrs(
        &mut self,
        instrs: &[SsrInstr],
        env: &mut FrameEnv<'_>,
        slot: &mut Option<&mut SlotCallback<'a, '_>>,
    ) -> Result<(), InterpError> {
        for instr in instrs {
            match instr {
                SsrInstr::Let { dst, expr, .. } | SsrInstr::Assign { dst, expr } => {
                    let val = self.eval_expr(expr, env)?;
                    env.locals.insert(*dst, val);
                }
                SsrInstr::AllocNodeId { dst } => {
                    let id = self.next_node_id();
                    env.nodes.insert(*dst, id);
                }
                SsrInstr::KeepNodeRef { .. } => {}
                SsrInstr::RenderSlot { name, fallback } => {
                    let rendered = if let Some(render_slot) = slot.as_deref_mut() {
                        render_slot(self, name.as_deref())?
                    } else {
                        false
                    };
                    if !rendered && !fallback.is_empty() {
                        self.eval_instrs(fallback, env, slot)?;
                    }
                }
                SsrInstr::AllocSignal { dst, ty, init } => {
                    let val = self.eval_expr(init, env)?;
                    let slot = kbp::encode_value(&mut self.kbp, self.module, Some(*ty), &val);
                    let sig_id = self.kbp.alloc_signal(slot);
                    env.signals.insert(*dst, sig_id);
                }
                SsrInstr::RegisterComputed {
                    target_sig,
                    fn_sym,
                    deps,
                } => {
                    let target = env.signal(*target_sig)?;
                    let mut dep_ids = Vec::with_capacity(deps.len());
                    for &d in deps {
                        dep_ids.push(env.signal(d)?);
                    }
                    self.kbp.register_computed(target, fn_sym, &dep_ids);
                }
                SsrInstr::EncodeScope {
                    dst_scope,
                    parent_scope,
                    schema_id,
                    captures,
                    signals,
                } => {
                    let parent_id = match parent_scope {
                        Some(p) => env.scope(*p)?,
                        None => NO_PARENT_SCOPE,
                    };
                    let scope_id = if let Some(sid) = schema_id {
                        let props_off = if let Some(cap) = captures.first() {
                            let val = self.eval_expr(cap, env)?;
                            match val {
                                IrValue::Struct { schema_id, fields } => kbp::encode_struct_value(
                                    &mut self.kbp,
                                    self.module,
                                    schema_id,
                                    &fields,
                                ),
                                _ => 0,
                            }
                        } else {
                            0
                        };
                        let mut sig_ids = Vec::with_capacity(signals.len());
                        for &s in signals {
                            sig_ids.push(env.signal(s)?);
                        }
                        self.kbp
                            .encode_component_scope(parent_id, *sid, props_off, &sig_ids)
                    } else {
                        let mut slots: Vec<TaggedSlot> = Vec::with_capacity(captures.len());
                        for cap in captures {
                            let val = self.eval_expr(cap, env)?;
                            slots.push(kbp::encode_value(&mut self.kbp, self.module, None, &val));
                        }
                        self.kbp.encode_lexical_scope(parent_id, &slots)
                    };
                    env.scopes.insert(*dst_scope, scope_id);
                }
                SsrInstr::AllocTextRun {
                    dst_run,
                    node,
                    child_idx,
                    seg_lens,
                } => {
                    let node_id = env.node(*node)?;
                    let mut lens = Vec::with_capacity(seg_lens.len());
                    for seg in seg_lens {
                        match seg {
                            TextSegLen::StaticUtf16(n) => lens.push(*n),
                            TextSegLen::DynamicUtf16(l) => {
                                let v = as_i32(env.local(*l)?)?;
                                lens.push(v.max(0) as u16);
                            }
                        }
                    }
                    let run_id = self.kbp.alloc_text_run(node_id, *child_idx, &lens);
                    env.text_runs.insert(*dst_run, run_id);
                }
                SsrInstr::BindDom { sig, target } => {
                    let sig_id = env.signal(*sig)?;
                    self.bind_dom_target(sig_id, target, env)?;
                }
                SsrInstr::BindPropDom {
                    prop_field_idx,
                    target,
                } => {
                    if let Some(&sig_id) = env.prop_sigs.get(prop_field_idx) {
                        self.bind_dom_target(sig_id, target, env)?;
                    }
                }
                SsrInstr::WriteStaticBytes(bytes) => {
                    self.html.extend_from_slice(bytes);
                }
                SsrInstr::WriteNodeIdAttr { node, has_user_id } => {
                    let node_id = env.node(*node)?;
                    if *has_user_id {
                        self.html.extend_from_slice(b" data-kv=\"");
                    } else {
                        self.html.extend_from_slice(b" id=\"_kv");
                    }
                    write_base36_u32(&mut self.html, node_id);
                    self.html.push(b'"');
                }
                SsrInstr::WriteMountAttr {
                    node,
                    mount_syms,
                    scope,
                    trigger,
                } => {
                    if !mount_syms.is_empty() {
                        let node_id = env.node(*node)?;
                        let scope_id = env.scope(*scope)?;
                        let joined = mount_syms.join(",");
                        if let Some(trig) = trigger {
                            let _ = write!(
                                self.html,
                                " data-kv-mount=\"{node_id}:{joined}:{scope_id}:{trig}\""
                            );
                        } else {
                            let _ = write!(
                                self.html,
                                " data-kv-mount=\"{node_id}:{joined}:{scope_id}\""
                            );
                        }
                    }
                }
                SsrInstr::WriteIslandAttr {
                    chunk_sym,
                    scope,
                    trigger,
                } => {
                    let scope_id = env.scope(*scope)?;
                    let _ = write!(
                        self.html,
                        " data-kv-island=\"{chunk_sym}:{scope_id}:{trigger}\""
                    );
                }
                SsrInstr::WriteActionAttr {
                    event,
                    chunk_sym,
                    scope,
                    mount_node,
                    modifiers,
                } => {
                    let scope_id = env.scope(*scope)?;
                    let _ = write!(self.html, " data-kv-{event}=\"{chunk_sym}|{scope_id}");
                    if *modifiers != 0 {
                        if let Some(mn) = mount_node {
                            let mn_id = env.node(*mn)?;
                            let _ = write!(self.html, "|{mn_id}|{modifiers}");
                        } else {
                            let _ = write!(self.html, "||{modifiers}");
                        }
                    } else if let Some(mn) = mount_node {
                        let mn_id = env.node(*mn)?;
                        let _ = write!(self.html, "|{mn_id}");
                    }
                    self.html.push(b'"');
                }
                SsrInstr::WriteForwardedActionAttr {
                    event,
                    prop_name,
                    modifiers,
                } => {
                    if let Some((chunk_sym, scope_id, mount_node_id, hmods)) =
                        env.handlers.get(prop_name)
                    {
                        let mods = *hmods | *modifiers;
                        let _ = write!(self.html, " data-kv-{event}=\"{chunk_sym}|{scope_id}");
                        if mods != 0 {
                            if let Some(mn_id) = mount_node_id {
                                let _ = write!(self.html, "|{mn_id}|{mods}");
                            } else {
                                let _ = write!(self.html, "||{mods}");
                            }
                        } else if let Some(mn_id) = mount_node_id {
                            let _ = write!(self.html, "|{mn_id}");
                        }
                        self.html.push(b'"');
                    }
                }
                SsrInstr::WriteNumber { expr, ty } => {
                    let val = self.eval_expr(expr, env)?;
                    match ty {
                        IrType::Bool => {
                            let b = as_bool(&val)?;
                            self.html
                                .extend_from_slice(if b { b"true" } else { b"false" });
                        }
                        IrType::I32 => {
                            let n = as_i32(&val)?;
                            let _ = write!(self.html, "{n}");
                        }
                        IrType::I64 | IrType::Timestamp => {
                            let n = as_i64(&val)?;
                            let _ = write!(self.html, "{n}");
                        }
                        IrType::F64 => {
                            let n = as_f64(&val)?;
                            write_f64(&mut self.html, n);
                        }
                        _ => {
                            let s = format_display(&val);
                            write_escaped_html(&mut self.html, &s);
                        }
                    }
                }
                SsrInstr::WriteEscapedText {
                    expr,
                    utf16_len_dst,
                } => {
                    let val = self.eval_expr(expr, env)?;
                    let text = format_display(&val);
                    let units = utf16_code_units(&text);
                    write_escaped_html(&mut self.html, &text);
                    if let Some(dst) = utf16_len_dst {
                        env.locals.insert(*dst, IrValue::I32(i32::from(units)));
                    }
                }
                SsrInstr::WriteTrustedHtml(expr) => {
                    let val = self.eval_expr(expr, env)?;
                    let text = format_display(&val);
                    self.html.extend_from_slice(text.as_bytes());
                }
                SsrInstr::WriteDynamicAttrs { expr } => {
                    let val = self.eval_expr(expr, env)?;
                    let write_attr = |html: &mut Vec<u8>, k: &str, v: &IrValue| {
                        let valid_name = !k.is_empty()
                            && k.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':')
                            });
                        if !valid_name {
                            return;
                        }
                        let name = if k == "className" { "class" } else { k };
                        match v {
                            IrValue::Null | IrValue::Bool(false) => {}
                            IrValue::Bool(true) => {
                                html.push(b' ');
                                html.extend_from_slice(name.as_bytes());
                            }
                            other => {
                                html.push(b' ');
                                html.extend_from_slice(name.as_bytes());
                                html.extend_from_slice(b"=\"");
                                write_escaped_html(html, &format_display(other));
                                html.push(b'"');
                            }
                        }
                    };
                    match val {
                        IrValue::Map(entries) => {
                            for (k, v) in entries {
                                write_attr(&mut self.html, &format_display(&k), &v);
                            }
                        }
                        IrValue::Struct { fields, .. } => {
                            for (k, v) in fields {
                                write_attr(&mut self.html, &k, &v);
                            }
                        }
                        _ => {}
                    }
                }
                SsrInstr::OpenDynamicTag { tag_expr } => {
                    let raw = format_display(&self.eval_expr(tag_expr, env)?);
                    let tag = sanitize_dynamic_tag(&raw);
                    self.html.push(b'<');
                    self.html.extend_from_slice(tag.as_bytes());
                }
                SsrInstr::CloseDynamicTag { tag_expr } => {
                    let raw = format_display(&self.eval_expr(tag_expr, env)?);
                    let tag = sanitize_dynamic_tag(&raw);
                    if !is_void_html_element(tag) {
                        self.html.extend_from_slice(b"</");
                        self.html.extend_from_slice(tag.as_bytes());
                        self.html.push(b'>');
                    }
                }
                SsrInstr::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let c = as_bool(&self.eval_expr(cond, env)?)?;
                    if c {
                        self.eval_instrs(then_body, env, slot)?;
                    } else {
                        self.eval_instrs(else_body, env, slot)?;
                    }
                }
                SsrInstr::ForEach {
                    item_var,
                    iter,
                    body,
                    ..
                } => {
                    let coll = self.eval_expr(iter, env)?;
                    let items: Vec<IrValue> = match coll {
                        IrValue::List(v) | IrValue::Set(v) | IrValue::Tuple(v) => v,
                        IrValue::Map(entries) => entries.into_iter().map(|(_, v)| v).collect(),
                        other => {
                            return Err(InterpError::TypeMismatch {
                                expected: "collection",
                                got: kind_name(&other),
                            });
                        }
                    };
                    for item in items {
                        env.locals.insert(*item_var, item);
                        self.eval_instrs(body, env, slot)?;
                    }
                }
                SsrInstr::RenderChild {
                    component_idx,
                    props_expr,
                    default_slot,
                    named_slots,
                    prop_signals,
                    handler_props,
                } => {
                    let child_props = self.eval_expr(props_expr, env)?;
                    let mut child_prop_sigs = HashMap::with_capacity(prop_signals.len());
                    for &(f_idx, sig_slot) in prop_signals {
                        if let Ok(sig_id) = env.signal(sig_slot) {
                            child_prop_sigs.insert(f_idx, sig_id);
                        }
                    }
                    let mut child_handlers = HashMap::with_capacity(handler_props.len());
                    for h in handler_props {
                        if let Ok(scope_id) = env.scope(h.scope) {
                            let mn_id = h.mount_node.and_then(|n| env.node(n).ok());
                            child_handlers.insert(
                                h.prop_name.clone(),
                                (h.chunk_sym.clone(), scope_id, mn_id, h.modifiers),
                            );
                        }
                    }
                    if default_slot.is_none() && named_slots.is_empty() {
                        self.eval_component_full(
                            *component_idx,
                            &child_props,
                            &mut None,
                            child_prop_sigs,
                            child_handlers,
                        )?;
                    } else {
                        let mut child_slot_dispatch =
                            |state: &mut Self, slot_name: Option<&str>| {
                                let target = match slot_name {
                                    None => default_slot.as_deref(),
                                    Some(n) => named_slots
                                        .iter()
                                        .find(|(k, _)| k == n)
                                        .map(|(_, body)| body.as_slice()),
                                };
                                if let Some(slot_body) = target {
                                    state.eval_instrs(slot_body, env, slot)?;
                                    Ok(true)
                                } else {
                                    Ok(false)
                                }
                            };
                        let mut slot_ref: Option<&mut SlotCallback<'a, '_>> =
                            Some(&mut child_slot_dispatch);
                        self.eval_component_full(
                            *component_idx,
                            &child_props,
                            &mut slot_ref,
                            child_prop_sigs,
                            child_handlers,
                        )?;
                    }
                }
                SsrInstr::RenderAsyncBoundary {
                    slot_id,
                    fallback_body,
                    task_id,
                    input_args,
                } => {
                    let _ = write!(self.html, "<div {ATTR_SLOT}=\"{slot_id}\">");
                    let resolved = self.async_slot_props.and_then(|map| map.get(slot_id)).zip(
                        self.module
                            .async_tasks
                            .iter()
                            .find(|t| t.task_id == *task_id),
                    );
                    if let Some((raw_slot_props, task)) = resolved {
                        let mut merged_props = raw_slot_props.clone();
                        if !input_args.is_empty() {
                            let mut evaled_args = Vec::with_capacity(input_args.len());
                            for (arg_name, arg_expr) in input_args {
                                evaled_args
                                    .push((arg_name.clone(), self.eval_expr(arg_expr, env)?));
                            }
                            match &mut merged_props {
                                IrValue::Struct { schema_id, fields } => {
                                    if let IrType::Struct(full_sid) = task.props_type {
                                        *schema_id = full_sid;
                                    }
                                    for (k, v) in evaled_args {
                                        if let Some(existing) =
                                            fields.iter_mut().find(|(ek, _)| *ek == k)
                                        {
                                            existing.1 = v;
                                        } else {
                                            fields.push((k, v));
                                        }
                                    }
                                }
                                IrValue::Null => {
                                    let full_sid = match task.props_type {
                                        IrType::Struct(sid) => sid,
                                        _ => 0,
                                    };
                                    merged_props = IrValue::Struct {
                                        schema_id: full_sid,
                                        fields: evaled_args,
                                    };
                                }
                                _ => {}
                            }
                        }

                        let slot_frame_id = self.base_async_frame_id.saturating_add(*slot_id);
                        let mut slot_state = RenderState {
                            module: self.module,
                            html: Vec::with_capacity(256),
                            kbp: KbpBuilder::new(slot_frame_id, self.kbp.build_hash()),
                            frame_id: slot_frame_id,
                            base_async_frame_id: self.base_async_frame_id,
                            async_slot_props: self.async_slot_props,
                            extra_frames: Vec::new(),
                            next_local_node_id: 0,
                            depth: self.depth,
                        };
                        slot_state.eval_component_with_slot(
                            task.component_idx,
                            &merged_props,
                            &mut None,
                        )?;
                        self.html.extend_from_slice(&slot_state.html);
                        if !slot_state.kbp.is_empty() {
                            self.extra_frames
                                .push((slot_frame_id, slot_state.kbp.into_bytes()));
                        }
                        self.extra_frames.extend(slot_state.extra_frames);
                    } else {
                        self.eval_instrs(fallback_body, env, slot)?;
                    }
                    self.html.extend_from_slice(b"</div>");
                }
            }
        }
        Ok(())
    }

    fn bind_dom_target(
        &mut self,
        sig_id: u32,
        target: &IrBindTarget,
        env: &FrameEnv<'_>,
    ) -> Result<(), InterpError> {
        match target {
            IrBindTarget::TextFull { node } => {
                self.kbp.bind_dom_text_full(sig_id, env.node(*node)?);
            }
            IrBindTarget::TextPart { run, part_idx } => {
                self.kbp
                    .bind_dom_text_part(sig_id, env.text_run(*run)?, *part_idx);
            }
            IrBindTarget::Attr { node, name, kind } => {
                kbp::bind_dom_attr(&mut self.kbp, sig_id, env.node(*node)?, name, *kind);
            }
            IrBindTarget::StructuralBlock {
                anchor_node,
                block_sym,
            } => {
                self.kbp
                    .bind_dom_structural_block(sig_id, env.node(*anchor_node)?, block_sym);
            }
        }
        Ok(())
    }

    fn eval_expr(&self, expr: &IrExpr, env: &FrameEnv<'_>) -> Result<IrValue, InterpError> {
        self.eval_expr_with_locals(expr, Some(env.props), &env.locals, 0)
    }

    fn eval_expr_with_locals(
        &self,
        expr: &IrExpr,
        props: Option<&IrValue>,
        locals: &HashMap<LocalId, IrValue>,
        fn_depth: usize,
    ) -> Result<IrValue, InterpError> {
        match expr {
            IrExpr::ConstNull => Ok(IrValue::Null),
            IrExpr::ConstBool(b) => Ok(IrValue::Bool(*b)),
            IrExpr::ConstI32(v) => Ok(IrValue::I32(*v)),
            IrExpr::ConstI64(v) => Ok(IrValue::I64(*v)),
            IrExpr::ConstF64(v) => Ok(IrValue::F64(*v)),
            IrExpr::ConstStr(s) => Ok(IrValue::Str(s.clone())),
            IrExpr::Props => Ok(props.cloned().unwrap_or(IrValue::Null)),
            IrExpr::Local(id) => locals
                .get(id)
                .cloned()
                .ok_or(InterpError::MissingLocal(*id)),
            IrExpr::Field {
                base, field_idx, ..
            }
            | IrExpr::OptionalField {
                base, field_idx, ..
            } => {
                let base_val = self.eval_expr_with_locals(base, props, locals, fn_depth)?;
                match base_val {
                    IrValue::Null => Ok(IrValue::Null),
                    IrValue::Struct { schema_id, fields } => {
                        let schema = self
                            .module
                            .resolve_struct(schema_id)
                            .ok_or(InterpError::SchemaNotFound(schema_id))?;
                        let field_schema = schema.fields.get(usize::from(*field_idx)).ok_or(
                            InterpError::FieldOutOfBounds {
                                schema_id,
                                field_idx: *field_idx,
                            },
                        )?;
                        let found = fields
                            .into_iter()
                            .find(|(k, _)| k == &field_schema.name)
                            .map_or(IrValue::Null, |(_, v)| v);
                        Ok(found)
                    }
                    other => Err(InterpError::TypeMismatch {
                        expected: "Struct",
                        got: kind_name(&other),
                    }),
                }
            }
            IrExpr::Cast {
                expr: inner,
                target_ty,
            } => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                match target_ty {
                    IrType::Bool => Ok(IrValue::Bool(is_truthy(&v))),
                    IrType::I32 => Ok(IrValue::I32(as_i32(&v)?)),
                    IrType::I64 => Ok(IrValue::I64(as_i64(&v)?)),
                    IrType::F64 => Ok(IrValue::F64(as_f64(&v)?)),
                    IrType::Timestamp => Ok(IrValue::Timestamp(as_i64(&v)?)),
                    IrType::Utf8Str | IrType::TrustedHtml => Ok(IrValue::Str(format_display(&v))),
                    _ => Ok(v),
                }
            }
            IrExpr::BinOp { op, lhs, rhs, ty } => {
                if *op == BinOpKind::And {
                    let lv = self.eval_expr_with_locals(lhs, props, locals, fn_depth)?;
                    if !is_truthy(&lv) {
                        return Ok(if *ty == IrType::Bool {
                            IrValue::Bool(false)
                        } else {
                            lv
                        });
                    }
                    let rv = self.eval_expr_with_locals(rhs, props, locals, fn_depth)?;
                    return Ok(if *ty == IrType::Bool {
                        IrValue::Bool(is_truthy(&rv))
                    } else {
                        rv
                    });
                }
                if *op == BinOpKind::Or {
                    let lv = self.eval_expr_with_locals(lhs, props, locals, fn_depth)?;
                    if is_truthy(&lv) {
                        return Ok(if *ty == IrType::Bool {
                            IrValue::Bool(true)
                        } else {
                            lv
                        });
                    }
                    let rv = self.eval_expr_with_locals(rhs, props, locals, fn_depth)?;
                    return Ok(if *ty == IrType::Bool {
                        IrValue::Bool(is_truthy(&rv))
                    } else {
                        rv
                    });
                }
                let lv = self.eval_expr_with_locals(lhs, props, locals, fn_depth)?;
                let rv = self.eval_expr_with_locals(rhs, props, locals, fn_depth)?;
                eval_binop(*op, &lv, &rv, *ty)
            }
            IrExpr::UnaryOp {
                op,
                expr: inner,
                ty,
            } => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                match op {
                    UnaryOpKind::Not => Ok(IrValue::Bool(!as_bool(&v)?)),
                    UnaryOpKind::Neg => match ty {
                        IrType::I32 => Ok(IrValue::I32(as_i32(&v)?.wrapping_neg())),
                        IrType::I64 => Ok(IrValue::I64(as_i64(&v)?.wrapping_neg())),
                        _ => Ok(IrValue::F64(-as_f64(&v)?)),
                    },
                    UnaryOpKind::BitNot => match ty {
                        IrType::I64 => Ok(IrValue::I64(!as_i64(&v)?)),
                        _ => Ok(IrValue::I32(!as_i32(&v)?)),
                    },
                    UnaryOpKind::Trunc => {
                        let t = as_f64(&v)?.trunc();
                        match ty {
                            IrType::I32 => Ok(IrValue::I32(t as i32)),
                            IrType::I64 => Ok(IrValue::I64(t as i64)),
                            _ => Ok(IrValue::F64(t)),
                        }
                    }
                }
            }
            IrExpr::FormatFixed { val, digits } => {
                let n = as_f64(&self.eval_expr_with_locals(val, props, locals, fn_depth)?)?;
                Ok(IrValue::Str(format_fixed(n, *digits)))
            }
            IrExpr::StrConcat(parts) => {
                let mut out = String::new();
                for part in parts {
                    let v = self.eval_expr_with_locals(part, props, locals, fn_depth)?;
                    out.push_str(&format_display(&v));
                }
                Ok(IrValue::Str(out))
            }
            IrExpr::CollectionLen(inner) => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                let len = match v {
                    IrValue::List(a) | IrValue::Set(a) | IrValue::Tuple(a) => a.len(),
                    IrValue::Map(m) => m.len(),
                    IrValue::Bytes(b) => b.len(),
                    IrValue::Str(s) => s.encode_utf16().count(),
                    other => {
                        return Err(InterpError::TypeMismatch {
                            expected: "collection",
                            got: kind_name(&other),
                        });
                    }
                };
                Ok(IrValue::I32(len as i32))
            }
            IrExpr::IsSome(inner) => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                Ok(IrValue::Bool(!matches!(v, IrValue::Null)))
            }
            IrExpr::PureCall { fn_id, args, .. } => {
                if fn_depth >= MAX_RECURSION_DEPTH {
                    return Err(InterpError::MaxRecursionDepthExceeded);
                }
                let func = self
                    .module
                    .functions
                    .iter()
                    .find(|f| f.id == *fn_id)
                    .ok_or(InterpError::PureFunctionNotFound(*fn_id))?;
                let mut fn_locals = HashMap::new();
                for (param, arg_expr) in func.params.iter().zip(args.iter()) {
                    let arg_val = self.eval_expr_with_locals(arg_expr, props, locals, fn_depth)?;
                    fn_locals.insert(param.local, arg_val);
                }
                match self.eval_pure_stmts(&func.body, &mut fn_locals, fn_depth + 1)? {
                    PureFlow::Return(ret) => Ok(ret),
                    PureFlow::Next | PureFlow::Break | PureFlow::Continue => Ok(IrValue::Null),
                }
            }
            IrExpr::StructLit { schema_id, fields } => {
                let schema = self
                    .module
                    .resolve_struct(*schema_id)
                    .ok_or(InterpError::SchemaNotFound(*schema_id))?;
                let mut evaluated = Vec::with_capacity(schema.fields.len());
                for (idx, field_schema) in schema.fields.iter().enumerate() {
                    let val = if let Some(expr) = fields.get(idx) {
                        self.eval_expr_with_locals(expr, props, locals, fn_depth)?
                    } else {
                        IrValue::Null
                    };
                    evaluated.push((field_schema.name.clone(), val));
                }
                Ok(IrValue::Struct {
                    schema_id: *schema_id,
                    fields: evaluated,
                })
            }
            IrExpr::ToBool(inner) => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                Ok(IrValue::Bool(is_truthy(&v)))
            }
            IrExpr::NullishCoalesce { lhs, rhs, .. } => {
                let lv = self.eval_expr_with_locals(lhs, props, locals, fn_depth)?;
                if matches!(lv, IrValue::Null) {
                    self.eval_expr_with_locals(rhs, props, locals, fn_depth)
                } else {
                    Ok(lv)
                }
            }
            IrExpr::Ternary {
                cond,
                then_expr,
                else_expr,
                ..
            } => {
                let cv = self.eval_expr_with_locals(cond, props, locals, fn_depth)?;
                if is_truthy(&cv) {
                    self.eval_expr_with_locals(then_expr, props, locals, fn_depth)
                } else {
                    self.eval_expr_with_locals(else_expr, props, locals, fn_depth)
                }
            }
            IrExpr::ListLit { items, .. } => {
                let mut evaluated = Vec::with_capacity(items.len());
                for item in items {
                    evaluated.push(self.eval_expr_with_locals(item, props, locals, fn_depth)?);
                }
                Ok(IrValue::List(evaluated))
            }
            IrExpr::Index { base, index, .. } | IrExpr::OptionalIndex { base, index, .. } => {
                let base_val = self.eval_expr_with_locals(base, props, locals, fn_depth)?;
                if matches!(base_val, IrValue::Null) {
                    return Ok(IrValue::Null);
                }
                let idx_val = self.eval_expr_with_locals(index, props, locals, fn_depth)?;
                match base_val {
                    IrValue::List(items) | IrValue::Tuple(items) => {
                        let i = as_i32(&idx_val)?;
                        if i < 0 {
                            Ok(IrValue::Null)
                        } else {
                            Ok(items.into_iter().nth(i as usize).unwrap_or(IrValue::Null))
                        }
                    }
                    IrValue::Map(entries) => {
                        let found = entries
                            .into_iter()
                            .find(|(k, _)| values_equal(k, &idx_val))
                            .map_or(IrValue::Null, |(_, v)| v);
                        Ok(found)
                    }
                    IrValue::Str(s) => Ok(utf16_index_str(&s, as_i32(&idx_val)?)),
                    other => Err(InterpError::TypeMismatch {
                        expected: "List, Tuple, Map, or Str",
                        got: kind_name(&other),
                    }),
                }
            }
            IrExpr::TypeOf(inner) => {
                let v = self.eval_expr_with_locals(inner, props, locals, fn_depth)?;
                let name = match v {
                    IrValue::Null => "undefined",
                    IrValue::Bool(_) => "boolean",
                    IrValue::I32(_) | IrValue::F64(_) => "number",
                    IrValue::I64(_) => "bigint",
                    IrValue::Str(_) => "string",
                    _ => "object",
                };
                Ok(IrValue::Str(name.to_owned()))
            }
            IrExpr::CallBuiltin { op, args, .. } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval_expr_with_locals(a, props, locals, fn_depth)?);
                }
                eval_builtin(*op, &vals)
            }
        }
    }

    fn eval_pure_stmts(
        &self,
        stmts: &[IrPureStmt],
        locals: &mut HashMap<LocalId, IrValue>,
        fn_depth: usize,
    ) -> Result<PureFlow, InterpError> {
        for stmt in stmts {
            match stmt {
                IrPureStmt::Let { dst, expr, .. } | IrPureStmt::Assign { dst, expr } => {
                    let val = self.eval_expr_with_locals(expr, None, locals, fn_depth)?;
                    locals.insert(*dst, val);
                }
                IrPureStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let c = is_truthy(&self.eval_expr_with_locals(cond, None, locals, fn_depth)?);
                    let branch = if c { then_body } else { else_body };
                    match self.eval_pure_stmts(branch, locals, fn_depth)? {
                        PureFlow::Next => {}
                        flow => return Ok(flow),
                    }
                }
                IrPureStmt::While { cond, body } => {
                    let mut iters = 0usize;
                    while is_truthy(&self.eval_expr_with_locals(cond, None, locals, fn_depth)?) {
                        iters += 1;
                        if iters > MAX_LOOP_ITERATIONS {
                            return Err(InterpError::MaxLoopIterationsExceeded);
                        }
                        match self.eval_pure_stmts(body, locals, fn_depth)? {
                            PureFlow::Next | PureFlow::Continue => {}
                            PureFlow::Break => break,
                            PureFlow::Return(val) => return Ok(PureFlow::Return(val)),
                        }
                    }
                }
                IrPureStmt::ForEach {
                    item_var,
                    iter,
                    body,
                    ..
                } => {
                    let iter_val = self.eval_expr_with_locals(iter, None, locals, fn_depth)?;
                    let items: Vec<IrValue> = match iter_val {
                        IrValue::List(v) | IrValue::Set(v) | IrValue::Tuple(v) => v,
                        IrValue::Map(entries) => entries.into_iter().map(|(_, v)| v).collect(),
                        IrValue::Str(s) => s.chars().map(|c| IrValue::Str(c.to_string())).collect(),
                        other => {
                            return Err(InterpError::TypeMismatch {
                                expected: "collection",
                                got: kind_name(&other),
                            });
                        }
                    };
                    for item in items {
                        locals.insert(*item_var, item);
                        match self.eval_pure_stmts(body, locals, fn_depth)? {
                            PureFlow::Next | PureFlow::Continue => {}
                            PureFlow::Break => break,
                            PureFlow::Return(val) => return Ok(PureFlow::Return(val)),
                        }
                    }
                }
                IrPureStmt::Break => return Ok(PureFlow::Break),
                IrPureStmt::Continue => return Ok(PureFlow::Continue),
                IrPureStmt::Return(expr) => {
                    let val = self.eval_expr_with_locals(expr, None, locals, fn_depth)?;
                    return Ok(PureFlow::Return(val));
                }
            }
        }
        Ok(PureFlow::Next)
    }
}

enum PureFlow {
    Next,
    Return(IrValue),
    Break,
    Continue,
}

fn sanitize_dynamic_tag(raw: &str) -> &str {
    if !raw.is_empty()
        && raw.as_bytes()[0].is_ascii_alphabetic()
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        raw
    } else {
        "div"
    }
}

fn eval_binop(
    op: BinOpKind,
    lhs: &IrValue,
    rhs: &IrValue,
    ty: IrType,
) -> Result<IrValue, InterpError> {
    if op == BinOpKind::Add && matches!(ty, IrType::Utf8Str | IrType::TrustedHtml) {
        return Ok(IrValue::Str(format!(
            "{}{}",
            format_display(lhs),
            format_display(rhs)
        )));
    }

    match op {
        BinOpKind::Eq => Ok(IrValue::Bool(values_equal(lhs, rhs))),
        BinOpKind::Ne => Ok(IrValue::Bool(!values_equal(lhs, rhs))),
        BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge => {
            let cmp = match (lhs, rhs) {
                (IrValue::Str(a), IrValue::Str(b)) => Some(a.cmp(b)),
                _ => as_f64(lhs)?.partial_cmp(&as_f64(rhs)?),
            };
            let res = matches!(
                (op, cmp),
                (BinOpKind::Lt, Some(Ordering::Less))
                    | (BinOpKind::Le, Some(Ordering::Less | Ordering::Equal))
                    | (BinOpKind::Gt, Some(Ordering::Greater))
                    | (BinOpKind::Ge, Some(Ordering::Greater | Ordering::Equal))
            );
            Ok(IrValue::Bool(res))
        }
        BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul | BinOpKind::Div | BinOpKind::Rem => {
            macro_rules! int_arith {
                ($l:expr, $r:expr, $variant:ident) => {{
                    let (l, r) = ($l, $r);
                    let v = match op {
                        BinOpKind::Add => l.wrapping_add(r),
                        BinOpKind::Sub => l.wrapping_sub(r),
                        BinOpKind::Mul => l.wrapping_mul(r),
                        BinOpKind::Div => {
                            if r == 0 {
                                0
                            } else {
                                l.wrapping_div(r)
                            }
                        }
                        BinOpKind::Rem => {
                            if r == 0 {
                                0
                            } else {
                                l.wrapping_rem(r)
                            }
                        }
                        _ => unreachable!(),
                    };
                    Ok(IrValue::$variant(v))
                }};
            }
            match ty {
                IrType::I32 => int_arith!(as_i32(lhs)?, as_i32(rhs)?, I32),
                IrType::I64 => int_arith!(as_i64(lhs)?, as_i64(rhs)?, I64),
                _ => {
                    let (l, r) = (as_f64(lhs)?, as_f64(rhs)?);
                    let v = match op {
                        BinOpKind::Add => l + r,
                        BinOpKind::Sub => l - r,
                        BinOpKind::Mul => l * r,
                        BinOpKind::Div => l / r,
                        BinOpKind::Rem => l % r,
                        _ => unreachable!(),
                    };
                    Ok(IrValue::F64(v))
                }
            }
        }
        BinOpKind::Pow => {
            let v = as_f64(lhs)?.powf(as_f64(rhs)?);
            Ok(match ty {
                IrType::I32 => IrValue::I32(v as i32),
                IrType::I64 => IrValue::I64(v as i64),
                _ => IrValue::F64(v),
            })
        }
        BinOpKind::BitAnd
        | BinOpKind::BitOr
        | BinOpKind::BitXor
        | BinOpKind::Shl
        | BinOpKind::Shr
        | BinOpKind::UShr => {
            if op == BinOpKind::UShr {
                let l = as_i32(lhs)? as u32;
                let r = (as_i32(rhs)? as u32) & 31;
                let shifted = l >> r;
                return Ok(match ty {
                    IrType::I32 => IrValue::I32(shifted as i32),
                    IrType::I64 => IrValue::I64(i64::from(shifted)),
                    _ => IrValue::F64(f64::from(shifted)),
                });
            }
            if ty == IrType::I64 {
                let l = as_i64(lhs)?;
                let v = match op {
                    BinOpKind::BitAnd => l & as_i64(rhs)?,
                    BinOpKind::BitOr => l | as_i64(rhs)?,
                    BinOpKind::BitXor => l ^ as_i64(rhs)?,
                    BinOpKind::Shl => l << ((as_i32(rhs)? as u32) & 63),
                    BinOpKind::Shr => l >> ((as_i32(rhs)? as u32) & 63),
                    _ => unreachable!(),
                };
                Ok(IrValue::I64(v))
            } else {
                let (l, r) = (as_i32(lhs)?, as_i32(rhs)?);
                let v = match op {
                    BinOpKind::BitAnd => l & r,
                    BinOpKind::BitOr => l | r,
                    BinOpKind::BitXor => l ^ r,
                    BinOpKind::Shl => l << ((r as u32) & 31),
                    BinOpKind::Shr => l >> ((r as u32) & 31),
                    _ => unreachable!(),
                };
                Ok(IrValue::I32(v))
            }
        }
        BinOpKind::And | BinOpKind::Or => unreachable!(),
    }
}
