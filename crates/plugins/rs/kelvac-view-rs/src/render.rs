use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use kelvac_ir::wire::{ATTR_EVENT_PREFIX, ATTR_ISLAND, ATTR_MOUNT, ATTR_SLOT};
use kelvac_ir::{
    AttrBindKind, IrBindTarget, IrComponent, IrExpr, IrFunction, IrPureStmt, IrType, LocalId,
    SsrInstr, TextSegLen, escape_html_bytes,
};
use kelvac_rs_common::CodeWriter;

use crate::emit::RustViewEmitter;
use crate::expr::{ExprCtx, is_copy_type, strip_outer_parens};

impl RustViewEmitter<'_> {
    pub(crate) fn emit_pure_function(&self, w: &mut CodeWriter, func: &IrFunction) {
        let name = &self.names.fn_names[&func.id];
        let ret_ty = self.rust_type(func.ret_ty);
        let mut assigned = HashSet::new();
        collect_pure_assigned_locals(&func.body, &mut assigned);

        let mut params_str = Vec::with_capacity(func.params.len());
        let mut local_types: HashMap<LocalId, IrType> = func.locals.iter().copied().collect();
        for p in &func.params {
            local_types.insert(p.local, p.ty);
            let pty = self.rust_type(p.ty);
            let mut_kw = if assigned.contains(&p.local) {
                "mut "
            } else {
                ""
            };
            params_str.push(format!("{mut_kw}l{}: {pty}", p.local.0));
        }

        w.block(
            &format!("pub fn {name}({}) -> {ret_ty}", params_str.join(", ")),
            |w| {
                let empty_borrowed = HashSet::new();
                let fn_ctx = ExprCtx {
                    props_type: None,
                    local_types: &local_types,
                    borrowed_locals: &empty_borrowed,
                };
                self.emit_pure_stmts(w, &func.body, func.ret_ty, &fn_ctx, &assigned);
            },
        );
        w.blank();
    }

    fn emit_pure_stmts(
        &self,
        w: &mut CodeWriter,
        stmts: &[IrPureStmt],
        ret_ty: IrType,
        ctx: &ExprCtx<'_>,
        assigned: &HashSet<LocalId>,
    ) {
        for stmt in stmts {
            match stmt {
                IrPureStmt::Let { dst, ty, expr } => {
                    let rty = self.rust_type(*ty);
                    let val_raw = self.emit_expr_owned(expr, Some(*ty), ctx);
                    let val = strip_outer_parens(&val_raw);
                    let mut_kw = if assigned.contains(dst) { "mut " } else { "" };
                    w.line_fmt(format_args!("let {mut_kw}l{}: {rty} = {val};", dst.0));
                }
                IrPureStmt::Assign { dst, expr } => {
                    let expected = ctx.local_types.get(dst).copied();
                    let val_raw = self.emit_expr_owned(expr, expected, ctx);
                    let val = strip_outer_parens(&val_raw);
                    w.line_fmt(format_args!("l{} = {val};", dst.0));
                }
                IrPureStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let c_raw = self.emit_expr_owned(cond, Some(IrType::Bool), ctx);
                    let c = strip_outer_parens(&c_raw);
                    w.line_fmt(format_args!("if {c} {{"));
                    w.indent();
                    self.emit_pure_stmts(w, then_body, ret_ty, ctx, assigned);
                    w.dedent();
                    if else_body.is_empty() {
                        w.line("}");
                    } else {
                        w.line("} else {");
                        w.indent();
                        self.emit_pure_stmts(w, else_body, ret_ty, ctx, assigned);
                        w.dedent();
                        w.line("}");
                    }
                }
                IrPureStmt::While { cond, body } => {
                    let c_raw = self.emit_expr_owned(cond, Some(IrType::Bool), ctx);
                    let c = strip_outer_parens(&c_raw);
                    w.block(&format!("while {c}"), |w| {
                        self.emit_pure_stmts(w, body, ret_ty, ctx, assigned);
                    });
                }
                IrPureStmt::ForEach {
                    item_var,
                    item_ty,
                    iter,
                    body,
                } => {
                    let iter_ref_raw = self.emit_expr_ref(iter, ctx);
                    let iter_ref = strip_outer_parens(&iter_ref_raw);
                    let iter_ty = self.infer_expr_type(iter, ctx);
                    let item_rty = self.rust_type(*item_ty);
                    let bind_expr = if is_copy_type(*item_ty) {
                        "*__kelva_item"
                    } else {
                        "__kelva_item.clone()"
                    };
                    let header = if matches!(iter_ty, Some(IrType::Map(_, _))) {
                        format!("for (_, __kelva_item) in {iter_ref}")
                    } else {
                        format!("for __kelva_item in {iter_ref}")
                    };
                    let mut_kw = if assigned.contains(item_var) {
                        "mut "
                    } else {
                        ""
                    };
                    w.block(&header, |w| {
                        w.line_fmt(format_args!(
                            "let {mut_kw}l{}: {item_rty} = {bind_expr};",
                            item_var.0
                        ));
                        let mut body_locals = ctx.local_types.clone();
                        body_locals.insert(*item_var, *item_ty);
                        let body_ctx = ExprCtx {
                            props_type: ctx.props_type,
                            local_types: &body_locals,
                            borrowed_locals: ctx.borrowed_locals,
                        };
                        self.emit_pure_stmts(w, body, ret_ty, &body_ctx, assigned);
                    });
                }
                IrPureStmt::Break => w.line("break;"),
                IrPureStmt::Continue => w.line("continue;"),
                IrPureStmt::Return(expr) => {
                    let val_raw = self.emit_expr_owned(expr, Some(ret_ty), ctx);
                    let val = strip_outer_parens(&val_raw);
                    w.line_fmt(format_args!("return {val};"));
                }
            }
        }
    }

    pub(crate) fn emit_component_render(&self, w: &mut CodeWriter, idx: usize, comp: &IrComponent) {
        let comp_snake = &self.names.comp_snake[idx];
        let props_ty = self.component_props_rust_type(comp);

        if let Some(paths) = self.route_paths_by_comp.get(&idx) {
            w.line_fmt(format_args!(
                "// component: {} (route: {})",
                comp.name,
                paths.join(", ")
            ));
        } else {
            w.line_fmt(format_args!("// component: {}", comp.name));
        }

        let emit_body = |w: &mut CodeWriter| {
            let mut assigned = HashSet::new();
            collect_ssr_assigned_locals(&comp.body, &mut assigned);
            w.line("let _ = props;");
            let mut local_types: HashMap<LocalId, IrType> = comp.locals.iter().copied().collect();
            let mut borrowed_locals = HashSet::new();
            self.emit_ssr_block(
                w,
                idx,
                comp,
                &comp.body,
                &mut local_types,
                &mut borrowed_locals,
                &assigned,
            );
        };

        let has_extended = comp.has_slot
            || !comp.named_slots.is_empty()
            || !comp.prop_sig_fields.is_empty()
            || !comp.handler_props.is_empty();

        if has_extended {
            let mut extra_params = Vec::new();
            if comp.has_slot {
                extra_params.push(
                    "mut __slot_default: Option<&mut dyn FnMut(&mut kelva::ssr::SsrContext)>"
                        .to_owned(),
                );
            }
            for (s_idx, sname) in comp.named_slots.iter().enumerate() {
                let ident = sanitize_slot_ident(sname);
                extra_params.push(format!(
                    "mut __nslot_{s_idx}_{ident}: Option<&mut dyn FnMut(&mut kelva::ssr::SsrContext)>"
                ));
            }
            if !comp.prop_sig_fields.is_empty() {
                extra_params.push("__prop_sigs: &[(u16, u32)]".to_owned());
            }
            if !comp.handler_props.is_empty() {
                extra_params.push("__handlers: &[(&str, &str, u32, Option<u32>, u8)]".to_owned());
            }
            w.block(
                &format!(
                    "fn render_{comp_snake}_slots(ctx: &mut kelva::ssr::SsrContext, props: &{props_ty}, {})",
                    extra_params.join(", ")
                ),
                emit_body,
            );
            w.blank();

            let mut call_args: Vec<&str> = Vec::new();
            if comp.has_slot {
                call_args.push("Some(&mut __cb)");
            }
            call_args.extend(std::iter::repeat_n("None", comp.named_slots.len()));
            if !comp.prop_sig_fields.is_empty() {
                call_args.push("&[]");
            }
            if !comp.handler_props.is_empty() {
                call_args.push("&[]");
            }
            let header = if comp.has_slot {
                format!(
                    "pub fn render_{comp_snake}<F: FnOnce(&mut kelva::ssr::SsrContext)>(ctx: &mut kelva::ssr::SsrContext, props: &{props_ty}, render_slot: F)"
                )
            } else {
                format!(
                    "pub fn render_{comp_snake}(ctx: &mut kelva::ssr::SsrContext, props: &{props_ty})"
                )
            };
            w.block(&header, |w| {
                if comp.has_slot {
                    w.line("let mut __f = Some(render_slot);");
                    w.line(
                        "let mut __cb = |__c: &mut kelva::ssr::SsrContext| { if let Some(__fn) = __f.take() { __fn(__c); } };",
                    );
                }
                w.line_fmt(format_args!(
                    "render_{comp_snake}_slots(ctx, props, {});",
                    call_args.join(", ")
                ));
            });
            w.blank();
            return;
        }

        w.block(
            &format!(
                "pub fn render_{comp_snake}(ctx: &mut kelva::ssr::SsrContext, props: &{props_ty})"
            ),
            emit_body,
        );
        w.blank();
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_ssr_block(
        &self,
        w: &mut CodeWriter,
        comp_idx: usize,
        comp: &IrComponent,
        instrs: &[SsrInstr],
        local_types: &mut HashMap<LocalId, IrType>,
        borrowed_locals: &mut HashSet<LocalId>,
        assigned: &HashSet<LocalId>,
    ) {
        for instr in instrs {
            let ectx = ExprCtx {
                props_type: Some(comp.props_type),
                local_types,
                borrowed_locals,
            };

            match instr {
                SsrInstr::Let { dst, ty, expr } => {
                    let rty = self.rust_type(*ty);
                    let val_raw = self.emit_expr_owned(expr, Some(*ty), &ectx);
                    let val = strip_outer_parens(&val_raw);
                    let mut_kw = if assigned.contains(dst) { "mut " } else { "" };
                    w.line_fmt(format_args!("let {mut_kw}l{}: {rty} = {val};", dst.0));
                    local_types.insert(*dst, *ty);
                    borrowed_locals.remove(dst);
                }
                SsrInstr::Assign { dst, expr } => {
                    let expected = local_types.get(dst).copied();
                    let val_raw = self.emit_expr_owned(expr, expected, &ectx);
                    let val = strip_outer_parens(&val_raw);
                    w.line_fmt(format_args!("l{} = {val};", dst.0));
                }
                SsrInstr::AllocNodeId { dst } => {
                    w.line_fmt(format_args!("let n{}: u32 = ctx.next_node_id();", dst.0));
                }
                SsrInstr::KeepNodeRef { node, ref_name } => {
                    w.line_fmt(format_args!("let _ = n{}; // ref: {ref_name:?}", node.0));
                }
                SsrInstr::AllocSignal { dst, ty, init } => {
                    self.emit_alloc_signal(w, dst.0, *ty, init, &ectx);
                }
                SsrInstr::RegisterComputed {
                    target_sig,
                    fn_sym,
                    deps,
                } => {
                    let dep_list: Vec<String> =
                        deps.iter().map(|d| format!("sig{}", d.0)).collect();
                    w.line_fmt(format_args!(
                        "ctx.kbp.register_computed(sig{}, {fn_sym:?}, &[{}]);",
                        target_sig.0,
                        dep_list.join(", ")
                    ));
                }
                SsrInstr::EncodeScope {
                    dst_scope,
                    parent_scope,
                    schema_id,
                    captures,
                    signals,
                } => {
                    let parent = parent_scope.map_or_else(
                        || "kelva::kbp::NO_PARENT_SCOPE".to_owned(),
                        |p| format!("scope{}", p.0),
                    );
                    if let Some(sid) = schema_id {
                        let sig_list: Vec<String> =
                            signals.iter().map(|s| format!("sig{}", s.0)).collect();
                        if *sid == comp.schema_id
                            && (captures.is_empty()
                                || (captures.len() == 1 && matches!(captures[0], IrExpr::Props)))
                        {
                            let csnake = &self.names.comp_snake[comp_idx];
                            w.line_fmt(format_args!(
                                "let scope{}: u32 = encode_{csnake}_scope(&mut ctx.kbp, {parent}, props, &[{}]);",
                                dst_scope.0,
                                sig_list.join(", ")
                            ));
                        } else if let Some(cap) = captures.first()
                            && let Some(ssnake) = self.names.struct_snake.get(sid)
                        {
                            let cap_ref = self.emit_expr_ref(cap, &ectx);
                            w.line_fmt(format_args!(
                                "let scope{}: u32 = {{ let props_off = encode_{ssnake}_kbp(&mut ctx.kbp, {cap_ref}); ctx.kbp.encode_component_scope({parent}, {sid}, props_off, &[{}]) }};",
                                dst_scope.0,
                                sig_list.join(", ")
                            ));
                        } else {
                            w.line_fmt(format_args!(
                                "let scope{}: u32 = ctx.kbp.encode_component_scope({parent}, {sid}, 0, &[{}]);",
                                dst_scope.0,
                                sig_list.join(", ")
                            ));
                        }
                    } else {
                        let mut slots = Vec::with_capacity(captures.len());
                        for cap in captures {
                            let cap_ty =
                                self.infer_expr_type(cap, &ectx).unwrap_or(IrType::Utf8Str);
                            let cap_ref = self.emit_expr_ref(cap, &ectx);
                            slots.push(self.encode_slot_expr("(&mut ctx.kbp)", cap_ty, &cap_ref));
                        }
                        w.line_fmt(format_args!(
                            "let scope{}: u32 = {{ let slots = [{}]; ctx.kbp.encode_lexical_scope({parent}, &slots) }};",
                            dst_scope.0,
                            slots.join(", ")
                        ));
                    }
                }
                SsrInstr::AllocTextRun {
                    dst_run,
                    node,
                    child_idx,
                    seg_lens,
                } => {
                    let lens: Vec<String> = seg_lens
                        .iter()
                        .map(|seg| match seg {
                            TextSegLen::StaticUtf16(n) => format!("{n}u16"),
                            TextSegLen::DynamicUtf16(l) => format!("l{} as u16", l.0),
                        })
                        .collect();
                    w.line_fmt(format_args!(
                        "let run{}: u32 = ctx.kbp.alloc_text_run(n{}, {child_idx}, &[{}]);",
                        dst_run.0,
                        node.0,
                        lens.join(", ")
                    ));
                }
                SsrInstr::BindDom { sig, target } => {
                    emit_bind_dom_call(w, &format!("sig{}", sig.0), target);
                }
                SsrInstr::BindPropDom {
                    prop_field_idx,
                    target,
                } => {
                    if !comp.prop_sig_fields.is_empty() {
                        w.block(
                            &format!(
                                "if let Some(&(_, __psig)) = __prop_sigs.iter().find(|&&(__f, _)| __f == {prop_field_idx})"
                            ),
                            |w| {
                                emit_bind_dom_call(w, "__psig", target);
                            },
                        );
                    }
                }
                SsrInstr::WriteStaticBytes(bytes) => {
                    if !bytes.is_empty() {
                        let lit = format_byte_literal(bytes);
                        w.line_fmt(format_args!("ctx.write_raw({lit});"));
                    }
                }
                SsrInstr::WriteNodeIdAttr { node, has_user_id } => {
                    if *has_user_id {
                        w.line("ctx.write_raw(b\" data-kv=\\\"\");");
                    } else {
                        w.line("ctx.write_raw(b\" id=\\\"_kv\");");
                    }
                    w.line_fmt(format_args!("ctx.write_base36_u32(n{});", node.0));
                    w.line("ctx.write_raw(b\"\\\"\");");
                }
                SsrInstr::WriteMountAttr {
                    node,
                    mount_syms,
                    scope,
                    trigger,
                } => {
                    if mount_syms.is_empty() {
                        continue;
                    }
                    let joined = mount_syms.join(",");
                    let attr_open = format_byte_literal(format!(" {ATTR_MOUNT}=\"").as_bytes());
                    w.line_fmt(format_args!("ctx.write_raw({attr_open});"));
                    w.line_fmt(format_args!("ctx.write_u32(n{});", node.0));
                    let mut mid_bytes = Vec::with_capacity(joined.len() + 2);
                    mid_bytes.push(b':');
                    mid_bytes.extend_from_slice(&escape_html_bytes(&joined));
                    mid_bytes.push(b':');
                    let mid = format_byte_literal(&mid_bytes);
                    w.line_fmt(format_args!("ctx.write_raw({mid});"));
                    w.line_fmt(format_args!("ctx.write_u32(scope{});", scope.0));
                    if let Some(trig) = trigger {
                        let mut suffix = Vec::with_capacity(trig.len() + 2);
                        suffix.push(b':');
                        suffix.extend_from_slice(&escape_html_bytes(trig));
                        suffix.push(b'"');
                        let suffix_lit = format_byte_literal(&suffix);
                        w.line_fmt(format_args!("ctx.write_raw({suffix_lit});"));
                    } else {
                        w.line("ctx.write_raw(b\"\\\"\");");
                    }
                }
                SsrInstr::WriteIslandAttr {
                    chunk_sym,
                    scope,
                    trigger,
                } => {
                    let mut prefix_bytes = Vec::with_capacity(chunk_sym.len() + 20);
                    prefix_bytes.push(b' ');
                    prefix_bytes.extend_from_slice(ATTR_ISLAND.as_bytes());
                    prefix_bytes.extend_from_slice(b"=\"");
                    prefix_bytes.extend_from_slice(&escape_html_bytes(chunk_sym));
                    prefix_bytes.push(b':');
                    let prefix = format_byte_literal(&prefix_bytes);
                    w.line_fmt(format_args!("ctx.write_raw({prefix});"));
                    w.line_fmt(format_args!("ctx.write_u32(scope{});", scope.0));
                    let mut suffix = Vec::with_capacity(trigger.len() + 2);
                    suffix.push(b':');
                    suffix.extend_from_slice(&escape_html_bytes(trigger));
                    suffix.push(b'"');
                    let suffix_lit = format_byte_literal(&suffix);
                    w.line_fmt(format_args!("ctx.write_raw({suffix_lit});"));
                }
                SsrInstr::WriteActionAttr {
                    event,
                    chunk_sym,
                    scope,
                    mount_node,
                    modifiers,
                } => {
                    let mut prefix_bytes = Vec::with_capacity(event.len() + chunk_sym.len() + 14);
                    prefix_bytes.push(b' ');
                    prefix_bytes.extend_from_slice(ATTR_EVENT_PREFIX.as_bytes());
                    prefix_bytes.extend_from_slice(&escape_html_bytes(event));
                    prefix_bytes.extend_from_slice(b"=\"");
                    prefix_bytes.extend_from_slice(&escape_html_bytes(chunk_sym));
                    prefix_bytes.push(b'|');
                    let prefix = format_byte_literal(&prefix_bytes);
                    w.line_fmt(format_args!("ctx.write_raw({prefix});"));
                    w.line_fmt(format_args!("ctx.write_u32(scope{});", scope.0));
                    if *modifiers != 0 {
                        if let Some(mn) = mount_node {
                            w.line("ctx.write_raw(b\"|\");");
                            w.line_fmt(format_args!("ctx.write_u32(n{});", mn.0));
                            w.line_fmt(format_args!("ctx.write_raw(b\"|{modifiers}\\\"\");"));
                        } else {
                            w.line_fmt(format_args!("ctx.write_raw(b\"||{modifiers}\\\"\");"));
                        }
                    } else {
                        if let Some(mn) = mount_node {
                            w.line("ctx.write_raw(b\"|\");");
                            w.line_fmt(format_args!("ctx.write_u32(n{});", mn.0));
                        }
                        w.line("ctx.write_raw(b\"\\\"\");");
                    }
                }
                SsrInstr::WriteForwardedActionAttr {
                    event,
                    prop_name,
                    modifiers,
                } => {
                    if !comp.handler_props.is_empty() {
                        let mut ev_prefix = Vec::with_capacity(event.len() + 14);
                        ev_prefix.push(b' ');
                        ev_prefix.extend_from_slice(ATTR_EVENT_PREFIX.as_bytes());
                        ev_prefix.extend_from_slice(&escape_html_bytes(event));
                        ev_prefix.extend_from_slice(b"=\"");
                        let ev_lit = format_byte_literal(&ev_prefix);
                        w.block(
                            &format!(
                                "if let Some(&(_, __hsym, __hscope, __hmn, __hmods)) = __handlers.iter().find(|&&(__k, _, _, _, _)| __k == {prop_name:?})"
                            ),
                            |w| {
                                w.line_fmt(format_args!("ctx.write_raw({ev_lit});"));
                                w.line("ctx.write_escaped(__hsym);");
                                w.line("ctx.write_raw(b\"|\");");
                                w.line("ctx.write_u32(__hscope);");
                                w.line_fmt(format_args!(
                                    "let __mods = __hmods | {modifiers}u8;"
                                ));
                                w.block("if __mods != 0", |w| {
                                    w.line("ctx.write_raw(b\"|\");");
                                    w.line(
                                        "if let Some(__mn) = __hmn { ctx.write_u32(__mn); }",
                                    );
                                    w.line("ctx.write_raw(b\"|\");");
                                    w.line("ctx.write_u32(u32::from(__mods));");
                                });
                                w.block("else if let Some(__mn) = __hmn", |w| {
                                    w.line("ctx.write_raw(b\"|\");");
                                    w.line("ctx.write_u32(__mn);");
                                });
                                w.line("ctx.write_raw(b\"\\\"\");");
                            },
                        );
                    }
                }
                SsrInstr::WriteNumber { expr, ty } => {
                    self.emit_write_number(w, expr, *ty, &ectx);
                }
                SsrInstr::WriteEscapedText {
                    expr,
                    utf16_len_dst,
                } => {
                    self.emit_write_escaped_text(w, expr, *utf16_len_dst, &ectx);
                    if let Some(dst) = utf16_len_dst {
                        local_types.insert(*dst, IrType::I32);
                        borrowed_locals.remove(dst);
                    }
                }
                SsrInstr::WriteTrustedHtml(expr) => {
                    let sref = self.emit_expr_str_ref(expr, &ectx);
                    w.line_fmt(format_args!("ctx.write_str_raw({sref});"));
                }
                SsrInstr::WriteDynamicAttrs { expr } => {
                    let map_ref = self.emit_expr_ref(expr, &ectx);
                    w.line_fmt(format_args!("ctx.write_dynamic_attrs({map_ref});"));
                }
                SsrInstr::OpenDynamicTag { tag_expr } => {
                    let sref = self.emit_expr_str_ref(tag_expr, &ectx);
                    w.line_fmt(format_args!("ctx.open_dynamic_tag({sref});"));
                }
                SsrInstr::CloseDynamicTag { tag_expr } => {
                    let sref = self.emit_expr_str_ref(tag_expr, &ectx);
                    w.line_fmt(format_args!("ctx.close_dynamic_tag({sref});"));
                }
                SsrInstr::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let c_raw = self.emit_expr_owned(cond, Some(IrType::Bool), &ectx);
                    let c = strip_outer_parens(&c_raw);
                    w.line_fmt(format_args!("if {c} {{"));
                    w.indent();
                    let mut then_locals = local_types.clone();
                    let mut then_borrowed = borrowed_locals.clone();
                    self.emit_ssr_block(
                        w,
                        comp_idx,
                        comp,
                        then_body,
                        &mut then_locals,
                        &mut then_borrowed,
                        assigned,
                    );
                    w.dedent();
                    if else_body.is_empty() {
                        w.line("}");
                    } else {
                        w.line("} else {");
                        w.indent();
                        let mut else_locals = local_types.clone();
                        let mut else_borrowed = borrowed_locals.clone();
                        self.emit_ssr_block(
                            w,
                            comp_idx,
                            comp,
                            else_body,
                            &mut else_locals,
                            &mut else_borrowed,
                            assigned,
                        );
                        w.dedent();
                        w.line("}");
                    }
                }
                SsrInstr::ForEach {
                    item_var,
                    item_ty,
                    iter,
                    body,
                } => {
                    let iter_ty = self.infer_expr_type(iter, &ectx);
                    let iter_ref_raw = self.emit_expr_ref(iter, &ectx);
                    let iter_ref = strip_outer_parens(&iter_ref_raw);
                    let item_rty = self.rust_type(*item_ty);
                    let is_mut = assigned.contains(item_var);
                    let borrow_item = !is_copy_type(*item_ty) && !is_mut;
                    let header = if matches!(iter_ty, Some(IrType::Map(_, _))) {
                        format!("for (_, __kelva_item) in {iter_ref}")
                    } else {
                        format!("for __kelva_item in {iter_ref}")
                    };
                    w.block(&header, |w| {
                        if borrow_item {
                            w.line_fmt(format_args!(
                                "let l{}: &{item_rty} = __kelva_item;",
                                item_var.0
                            ));
                        } else {
                            let bind_expr = if is_copy_type(*item_ty) {
                                "*__kelva_item"
                            } else {
                                "__kelva_item.clone()"
                            };
                            let mut_kw = if is_mut { "mut " } else { "" };
                            w.line_fmt(format_args!(
                                "let {mut_kw}l{}: {item_rty} = {bind_expr};",
                                item_var.0
                            ));
                        }
                        let mut body_locals = local_types.clone();
                        body_locals.insert(*item_var, *item_ty);
                        let mut body_borrowed = borrowed_locals.clone();
                        if borrow_item {
                            body_borrowed.insert(*item_var);
                        } else {
                            body_borrowed.remove(item_var);
                        }
                        self.emit_ssr_block(
                            w,
                            comp_idx,
                            comp,
                            body,
                            &mut body_locals,
                            &mut body_borrowed,
                            assigned,
                        );
                    });
                }
                SsrInstr::RenderChild {
                    component_idx,
                    props_expr,
                    default_slot,
                    named_slots,
                    prop_signals,
                    handler_props,
                } => {
                    if let Some(child) = self.ir.components.get(*component_idx as usize) {
                        let child_snake = &self.names.comp_snake[*component_idx as usize];
                        let expr_ty = self.infer_expr_type(props_expr, &ectx);
                        let props_arg = if expr_ty == Some(child.props_type) {
                            self.emit_expr_ref(props_expr, &ectx)
                        } else if let IrType::Struct(sid) = child.props_type
                            && self
                                .structs_by_id
                                .get(&sid)
                                .is_some_and(|s| s.fields.is_empty())
                        {
                            format!("&{} {{}}", self.names.struct_names[&sid])
                        } else {
                            self.emit_expr_ref(props_expr, &ectx)
                        };
                        let child_extended = child.has_slot
                            || !child.named_slots.is_empty()
                            || !child.prop_sig_fields.is_empty()
                            || !child.handler_props.is_empty();
                        if child_extended {
                            let indent_str = w.current_indent();
                            let mut extra_args: Vec<String> = Vec::new();
                            if child.has_slot {
                                extra_args.push(self.format_slot_arg(
                                    default_slot.as_deref(),
                                    comp_idx,
                                    comp,
                                    local_types,
                                    borrowed_locals,
                                    assigned,
                                    &indent_str,
                                ));
                            }
                            for sname in &child.named_slots {
                                let slot_body = named_slots
                                    .iter()
                                    .find(|(k, _)| k == sname)
                                    .map(|(_, body)| body.as_slice());
                                extra_args.push(self.format_slot_arg(
                                    slot_body,
                                    comp_idx,
                                    comp,
                                    local_types,
                                    borrowed_locals,
                                    assigned,
                                    &indent_str,
                                ));
                            }
                            if !child.prop_sig_fields.is_empty() {
                                let pairs: Vec<String> = prop_signals
                                    .iter()
                                    .map(|(f_idx, sig)| format!("({f_idx}u16, sig{})", sig.0))
                                    .collect();
                                extra_args.push(format!("&[{}]", pairs.join(", ")));
                            }
                            if !child.handler_props.is_empty() {
                                let entries: Vec<String> = handler_props
                                    .iter()
                                    .map(|h| {
                                        let mn = h.mount_node.map_or_else(
                                            || "None".to_owned(),
                                            |n| format!("Some(n{})", n.0),
                                        );
                                        format!(
                                            "({:?}, {:?}, scope{}, {mn}, {}u8)",
                                            h.prop_name, h.chunk_sym, h.scope.0, h.modifiers
                                        )
                                    })
                                    .collect();
                                extra_args.push(format!("&[{}]", entries.join(", ")));
                            }
                            w.line_fmt(format_args!(
                                "render_{child_snake}_slots(ctx, {props_arg}, {});",
                                extra_args.join(", ")
                            ));
                        } else {
                            w.line_fmt(format_args!("render_{child_snake}(ctx, {props_arg});"));
                        }
                    }
                }
                SsrInstr::RenderSlot { name, fallback } => {
                    let (has_param, param_var) = match name {
                        None => (comp.has_slot, "__slot_default".to_owned()),
                        Some(n) => comp
                            .named_slots
                            .iter()
                            .position(|s| s == n)
                            .map_or((false, String::new()), |s_idx| {
                                (true, format!("__nslot_{s_idx}_{}", sanitize_slot_ident(n)))
                            }),
                    };
                    if has_param {
                        if fallback.is_empty() {
                            w.line_fmt(format_args!(
                                "if let Some(__s) = {param_var}.as_mut() {{ __s(ctx); }}"
                            ));
                        } else {
                            w.line_fmt(format_args!("if let Some(__s) = {param_var}.as_mut() {{"));
                            w.indent();
                            w.line("__s(ctx);");
                            w.dedent();
                            w.line("} else {");
                            w.indent();
                            let mut fb_locals = local_types.clone();
                            let mut fb_borrowed = borrowed_locals.clone();
                            self.emit_ssr_block(
                                w,
                                comp_idx,
                                comp,
                                fallback,
                                &mut fb_locals,
                                &mut fb_borrowed,
                                assigned,
                            );
                            w.dedent();
                            w.line("}");
                        }
                    } else if !fallback.is_empty() {
                        let mut fb_locals = local_types.clone();
                        let mut fb_borrowed = borrowed_locals.clone();
                        self.emit_ssr_block(
                            w,
                            comp_idx,
                            comp,
                            fallback,
                            &mut fb_locals,
                            &mut fb_borrowed,
                            assigned,
                        );
                    }
                }
                SsrInstr::RenderAsyncBoundary {
                    slot_id,
                    fallback_body,
                    task_id,
                    input_args,
                } => {
                    let open =
                        format_byte_literal(format!("<div {ATTR_SLOT}=\"{slot_id}\">").as_bytes());
                    w.line_fmt(format_args!("// async boundary task {task_id}"));
                    if let Some(task) = self.ir.async_tasks.iter().find(|t| t.task_id == *task_id)
                        && let Some(IrType::Struct(args_sid)) = task.input_props_type
                        && let Some(args_schema) = self.structs_by_id.get(&args_sid)
                        && let Some(args_name) = self.names.struct_names.get(&args_sid)
                        && let Some(fnames) = self.names.struct_fields.get(&args_sid)
                    {
                        let mut field_inits = Vec::with_capacity(args_schema.fields.len());
                        for (f_idx, field) in args_schema.fields.iter().enumerate() {
                            let fname = &fnames[f_idx];
                            let fexpr = input_args
                                .iter()
                                .find(|(k, _)| k == &field.name)
                                .map_or(&IrExpr::ConstNull, |(_, e)| e);
                            let boxed = self.cyclic_struct_set.contains(&(args_sid, f_idx));
                            let val_raw = self.emit_expr_owned(fexpr, Some(field.ty), &ectx);
                            let val_clean = strip_outer_parens(&val_raw);
                            let val_code = if boxed {
                                if matches!(field.ty, IrType::Option(_)) {
                                    format!("({val_clean}).map(Box::new)")
                                } else {
                                    format!("Box::new({val_clean})")
                                }
                            } else {
                                val_clean.to_owned()
                            };
                            field_inits.push(format!("{fname}: {val_code}"));
                        }
                        w.line_fmt(format_args!(
                            "__push_async_args_{task_id}(props::{args_name} {{ {} }});",
                            field_inits.join(", ")
                        ));
                    }
                    w.line_fmt(format_args!("ctx.write_raw({open});"));
                    let mut fb_locals = local_types.clone();
                    let mut fb_borrowed = borrowed_locals.clone();
                    self.emit_ssr_block(
                        w,
                        comp_idx,
                        comp,
                        fallback_body,
                        &mut fb_locals,
                        &mut fb_borrowed,
                        assigned,
                    );
                    w.line("ctx.write_raw(b\"</div>\");");
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn format_slot_arg(
        &self,
        slot_body: Option<&[SsrInstr]>,
        comp_idx: usize,
        comp: &IrComponent,
        local_types: &HashMap<LocalId, IrType>,
        borrowed_locals: &HashSet<LocalId>,
        assigned: &HashSet<LocalId>,
        closing_indent: &str,
    ) -> String {
        let Some(body) = slot_body else {
            return "None".to_owned();
        };
        let mut inner = CodeWriter::with_capacity(256);
        let depth = (closing_indent.len() / 4) + 1;
        for _ in 0..depth {
            inner.indent();
        }
        let mut slot_locals = local_types.clone();
        let mut slot_borrowed = borrowed_locals.clone();
        self.emit_ssr_block(
            &mut inner,
            comp_idx,
            comp,
            body,
            &mut slot_locals,
            &mut slot_borrowed,
            assigned,
        );
        format!(
            "Some(&mut |ctx: &mut kelva::ssr::SsrContext| {{\n{}{closing_indent}}})",
            inner.into_string()
        )
    }

    fn emit_alloc_signal(
        &self,
        w: &mut CodeWriter,
        dst: u32,
        ty: IrType,
        init: &IrExpr,
        ctx: &ExprCtx<'_>,
    ) {
        match ty {
            IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 => {
                let method = match ty {
                    IrType::Bool => "alloc_bool_signal",
                    IrType::I32 => "alloc_i32_signal",
                    IrType::I64 => "alloc_i64_signal",
                    IrType::F64 => "alloc_f64_signal",
                    _ => unreachable!(),
                };
                let v = self.emit_expr_owned(init, Some(ty), ctx);
                w.line_fmt(format_args!("let sig{dst}: u32 = ctx.kbp.{method}({v});"));
            }
            IrType::Utf8Str | IrType::TrustedHtml => {
                let v = self.emit_expr_str_ref(init, ctx);
                w.line_fmt(format_args!(
                    "let sig{dst}: u32 = ctx.kbp.alloc_str_signal({v});"
                ));
            }
            other => {
                if matches!(init, IrExpr::ConstNull) {
                    w.line_fmt(format_args!(
                        "let sig{dst}: u32 = ctx.kbp.alloc_signal(kelva::kbp::TaggedSlot::null());"
                    ));
                } else {
                    let vref = if matches!(
                        init,
                        IrExpr::Props | IrExpr::Local(_) | IrExpr::Field { .. }
                    ) && self.infer_expr_type(init, ctx) == Some(other)
                    {
                        self.emit_expr_ref(init, ctx)
                    } else {
                        format!("&({})", self.emit_expr_owned(init, Some(other), ctx))
                    };
                    let slot = self.encode_slot_expr("(&mut ctx.kbp)", other, &vref);
                    w.line_fmt(format_args!(
                        "let sig{dst}: u32 = {{ let slot = {slot}; ctx.kbp.alloc_signal(slot) }};"
                    ));
                }
            }
        }
    }

    fn emit_write_number(&self, w: &mut CodeWriter, expr: &IrExpr, ty: IrType, ctx: &ExprCtx<'_>) {
        let (method, expected) = match ty {
            IrType::Bool => ("write_bool", IrType::Bool),
            IrType::I32 => ("write_i32", IrType::I32),
            IrType::I64 | IrType::Timestamp => ("write_i64", IrType::I64),
            IrType::F64 => ("write_f64", IrType::F64),
            _ => {
                let sref = self.emit_expr_str_ref(expr, ctx);
                w.line_fmt(format_args!("ctx.write_escaped({sref});"));
                return;
            }
        };
        let v = self.emit_expr_owned(expr, Some(expected), ctx);
        w.line_fmt(format_args!("ctx.{method}({v});"));
    }

    fn emit_write_escaped_text(
        &self,
        w: &mut CodeWriter,
        expr: &IrExpr,
        utf16_len_dst: Option<LocalId>,
        ctx: &ExprCtx<'_>,
    ) {
        let inferred = self.infer_expr_type(expr, ctx);
        let Some(dst) = utf16_len_dst else {
            if let Some(
                ty @ (IrType::Bool | IrType::I32 | IrType::I64 | IrType::Timestamp | IrType::F64),
            ) = inferred
            {
                self.emit_write_number(w, expr, ty, ctx);
            } else {
                let sref = self.emit_expr_str_ref(expr, ctx);
                w.line_fmt(format_args!("ctx.write_escaped({sref});"));
            }
            return;
        };

        let counted_expr = match inferred {
            Some(ty @ (IrType::I32 | IrType::I64 | IrType::Timestamp | IrType::F64)) => {
                let (method, expected) = match ty {
                    IrType::I32 => ("write_i32_counted", IrType::I32),
                    IrType::I64 | IrType::Timestamp => ("write_i64_counted", IrType::I64),
                    IrType::F64 => ("write_f64_counted", IrType::F64),
                    _ => unreachable!(),
                };
                let v = self.emit_expr_owned(expr, Some(expected), ctx);
                format!("i32::from(ctx.{method}({v}))")
            }
            Some(IrType::Bool) => {
                let v = self.emit_expr_owned(expr, Some(IrType::Bool), ctx);
                format!("{{ let __b = {v}; ctx.write_bool(__b); if __b {{ 4 }} else {{ 5 }} }}")
            }
            _ => {
                let sref = self.emit_expr_str_ref(expr, ctx);
                format!("i32::from(ctx.write_escaped_counted({sref}))")
            }
        };
        w.line_fmt(format_args!("let l{}: i32 = {counted_expr};", dst.0));
    }
}

fn emit_bind_dom_call(w: &mut CodeWriter, sig_var: &str, target: &IrBindTarget) {
    match target {
        IrBindTarget::TextFull { node } => {
            w.line_fmt(format_args!(
                "ctx.kbp.bind_dom_text_full({sig_var}, n{});",
                node.0
            ));
        }
        IrBindTarget::TextPart { run, part_idx } => {
            w.line_fmt(format_args!(
                "ctx.kbp.bind_dom_text_part({sig_var}, run{}, {part_idx});",
                run.0
            ));
        }
        IrBindTarget::Attr { node, name, kind } => {
            let method = match kind {
                AttrBindKind::Attr => "bind_dom_attr",
                AttrBindKind::BoolAttr => "bind_dom_bool_attr",
                AttrBindKind::ClassToggle => "bind_dom_class_toggle",
                AttrBindKind::StyleProp => "bind_dom_style_prop",
            };
            w.line_fmt(format_args!(
                "ctx.kbp.{method}({sig_var}, n{}, {name:?});",
                node.0
            ));
        }
        IrBindTarget::StructuralBlock {
            anchor_node,
            block_sym,
        } => {
            w.line_fmt(format_args!(
                "ctx.kbp.bind_dom_structural_block({sig_var}, n{}, {block_sym:?});",
                anchor_node.0
            ));
        }
    }
}

fn collect_pure_assigned_locals(stmts: &[IrPureStmt], out: &mut HashSet<LocalId>) {
    for stmt in stmts {
        match stmt {
            IrPureStmt::Assign { dst, .. } => {
                out.insert(*dst);
            }
            IrPureStmt::If {
                then_body,
                else_body,
                ..
            } => {
                collect_pure_assigned_locals(then_body, out);
                collect_pure_assigned_locals(else_body, out);
            }
            IrPureStmt::While { body, .. } | IrPureStmt::ForEach { body, .. } => {
                collect_pure_assigned_locals(body, out);
            }
            IrPureStmt::Let { .. }
            | IrPureStmt::Break
            | IrPureStmt::Continue
            | IrPureStmt::Return(_) => {}
        }
    }
}

fn collect_ssr_assigned_locals(instrs: &[SsrInstr], out: &mut HashSet<LocalId>) {
    for instr in instrs {
        if let SsrInstr::Assign { dst, .. } = instr {
            out.insert(*dst);
        }
        instr.visit_children(|child_body| collect_ssr_assigned_locals(child_body, out));
    }
}

fn sanitize_slot_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        format!("s_{out}")
    } else {
        out
    }
}

fn format_byte_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 4);
    out.push_str("b\"");
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7E => out.push(b as char),
            _ => {
                let _ = write!(out, "\\x{b:02X}");
            }
        }
    }
    out.push('"');
    out
}
