use std::collections::HashSet;
use std::fmt::Write as _;

use kelvac_ir::{IrStructField, IrType};
use kelvac_rs_common::{
    ActionSourceMeta, CodeWriter, ServerHandleEncodeMode, emit_encode_slot_expr,
};

use crate::emit::HyperTransportEmitter;
use crate::plan::{ModulePlans, RpcPlan};

#[derive(Clone, Copy)]
enum FieldOwner {
    Struct(u16),
    EnumVariant(u16, usize),
}

impl HyperTransportEmitter<'_> {
    pub(crate) fn emit_rpc_dispatch(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        let views = &self.views_module;
        let app_bound = if plans.has_method_actions {
            "__KelvaActions"
        } else {
            "Routes"
        };

        w.line_fmt(format_args!(
            "async fn dispatch_kelva_rpc<App: {app_bound}>("
        ));
        w.indent();
        w.line("req: kelva::http::Request<kelva_hyper::Incoming>,");
        w.line("handlers: std::sync::Arc<App>,");
        w.line("handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,");
        w.dedent();
        w.block(
            ") -> kelva::http::Response<kelva::transport::SsrStreamBody>",
            |w| {
                w.line_fmt(format_args!(
                    "let config = kelva::transport::RpcConfig::new({views}::BUILD_HASH).with_secure_cookie(SECURE_COOKIE);"
                ));
                w.block_suffix(
                    "kelva::transport::dispatch_rpc(req, config, handle_codec, async move |rpc, __req_ctx|",
                    ").await",
                    |w| {
                        w.line("let _ = (&handlers, &__req_ctx);");
                        w.line("let rpc = &rpc;");
                        w.line("let mut __rpc_budget: usize = MAX_RPC_DECODE_BUDGET;");
                        w.block("match rpc.rpc_id()", |w| {
                            for plan in &plans.rpc_plans {
                                w.block(&format!("{} =>", plan.rpc.rpc_id), |w| {
                                    for (idx, ((_, pty), pname)) in plan
                                        .rpc
                                        .params
                                        .iter()
                                        .zip(plan.param_names.iter())
                                        .enumerate()
                                    {
                                        w.line_fmt(format_args!(
                                            "let __slot_{idx} = rpc.arg_slot({idx})?;"
                                        ));
                                        let dec = self.emit_rpc_decode_slot(
                                            &format!("__slot_{idx}"),
                                            *pty,
                                            "MAX_RPC_DECODE_DEPTH",
                                            "&mut __rpc_budget",
                                            false,
                                        );
                                        w.line_fmt(format_args!("let {pname} = {dec};"));
                                    }

                                    if let (Some(action_idx), Some(meta)) =
                                        (plan.action_idx, &plan.action_meta)
                                    {
                                        let mut args = plan.param_names.clone();
                                        args.push("__req_ctx".to_owned());
                                        let await_suffix = if meta.is_async { ".await" } else { "" };
                                        w.line_fmt(format_args!(
                                            "__KelvaActions::__action_{action_idx}(handlers.as_ref(), {}){await_suffix}",
                                            args.join(", ")
                                        ));
                                        return;
                                    }

                                    if let Some(meta) = &plan.action_meta {
                                        self.emit_action_call_and_encode(
                                            w,
                                            plan,
                                            meta,
                                            &meta.path,
                                            "kelva",
                                            &self.views_module,
                                        );
                                        return;
                                    }

                                    let mut call_args = plan.param_names.clone();
                                    call_args.push("__req_ctx.actor_hash()".to_owned());
                                    w.line_fmt(format_args!(
                                        "let __ret = Routes::{}(handlers.as_ref(), {}).await?;",
                                        plan.method_name,
                                        call_args.join(", ")
                                    ));
                                    self.emit_rpc_return_encode(
                                        w,
                                        plan.rpc.ret_ty,
                                        "kelva",
                                        &self.views_module,
                                    );
                                });
                            }
                            w.line("_ => Err(kelva::transport::RpcDispatchError::NotFound),");
                        });
                    },
                );
            },
        );
        w.blank();
    }

    pub(crate) fn emit_action_call_and_encode(
        &self,
        w: &mut CodeWriter,
        plan: &RpcPlan<'_>,
        meta: &ActionSourceMeta,
        target: &str,
        kelva_path: &str,
        views_path: &str,
    ) {
        let mut call_args: Vec<String> = plan
            .param_names
            .iter()
            .enumerate()
            .map(
                |(idx, pname)| match meta.params.get(idx).map(String::as_str) {
                    Some("handle_val") => format!("{pname}.cast()"),
                    Some("handle_ref") => format!("&{pname}.cast()"),
                    Some("opt_handle_val") => format!("{pname}.map(|__h| __h.cast())"),
                    Some("vec_handle_val") => {
                        format!("{pname}.into_iter().map(|__h| __h.cast()).collect()")
                    }
                    Some("str_ref" | "bytes_ref" | "ref") => format!("&{pname}"),
                    _ => pname.clone(),
                },
            )
            .collect();

        if let Some(ctx_kind) = meta.ctx.as_deref() {
            let ctx_expr = match ctx_kind {
                "req_ref" => "&*__req_ctx",
                "req_mut" => "__req_ctx",
                "actor_hash_ref" => "&__req_ctx.actor_hash()",
                _ => "__req_ctx.actor_hash()",
            };
            let pos = meta
                .ctx_index
                .unwrap_or(call_args.len())
                .min(call_args.len());
            call_args.insert(pos, ctx_expr.to_owned());
        }

        let mut call_expr = format!("{target}({})", call_args.join(", "));
        if meta.is_async {
            call_expr.push_str(".await");
        }
        if meta.returns_result {
            w.line_fmt(format_args!(
                "let __ret = ({call_expr}).map_err({kelva_path}::transport::RpcDispatchError::from)?;"
            ));
        } else {
            w.line_fmt(format_args!("let __ret = {call_expr};"));
        }

        self.emit_rpc_return_encode(w, plan.rpc.ret_ty, kelva_path, views_path);
    }

    fn emit_rpc_return_encode(
        &self,
        w: &mut CodeWriter,
        ret_ty: IrType,
        kelva_path: &str,
        views_path: &str,
    ) {
        w.line_fmt(format_args!(
            "let mut kbp = {kelva_path}::kbp::KbpBuilder::new(0, {views_path}::BUILD_HASH);"
        ));
        let ret_slot = emit_encode_slot_expr(
            self.ir,
            &self.names,
            "(&mut kbp)",
            ret_ty,
            "&__ret",
            Some(views_path),
            ServerHandleEncodeMode::PushHandle,
        );
        w.line_fmt(format_args!("let __ret_slot = {ret_slot};"));
        w.line("kbp.alloc_signal(__ret_slot);");
        w.line("Ok(kbp)");
    }

    pub(crate) fn emit_rpc_schema_decoders(&self, w: &mut CodeWriter, rpc_plans: &[RpcPlan<'_>]) {
        let mut needed_structs = HashSet::new();
        let mut needed_enums = HashSet::new();
        let mut needed_unions = HashSet::new();
        for plan in rpc_plans {
            for (_, pty) in &plan.rpc.params {
                self.collect_referenced_schemas(
                    *pty,
                    &mut needed_structs,
                    &mut needed_enums,
                    &mut needed_unions,
                );
            }
        }

        w.line("const MAX_RPC_DECODE_DEPTH: usize = 64;");
        w.line("const MAX_RPC_DECODE_BUDGET: usize = 65_536;");
        w.blank();

        let props = &self.props_module;

        for s in &self.ir.structs {
            if !needed_structs.contains(&s.schema_id) {
                continue;
            }
            let snake = &self.names.struct_snake[&s.schema_id];
            let sname = &self.names.struct_names[&s.schema_id];
            let fnames = &self.names.struct_fields[&s.schema_id];

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, base_off: usize, depth: usize, budget: &mut usize) -> Result<{props}::{sname}, kelva::transport::RpcDispatchError>"
                ),
                |w| {
                    emit_rpc_depth_and_budget_guard(w);
                    if s.fields.is_empty() || s.byte_size == 0 {
                        w.line("let _ = (rpc, base_off);");
                        w.line_fmt(format_args!("Ok({props}::{sname} {{}})"));
                        return;
                    }
                    w.block(
                        "if base_off < rpc.value_buf_start() || !base_off.is_multiple_of(8)",
                        |w| {
                            w.line(
                                "return Err(kelva::transport::RpcDispatchError::BadRequest(\"invalid struct offset\".to_owned()));",
                            );
                        },
                    );
                    w.line_fmt(format_args!("let _ = rpc.read_slice(base_off, {})?;", s.byte_size));
                    w.block_suffix(&format!("Ok({props}::{sname}"), ")", |w| {
                        self.emit_rpc_decode_fields(
                            w,
                            &s.fields,
                            fnames,
                            FieldOwner::Struct(s.schema_id),
                        );
                    });
                },
            );
            w.blank();
        }

        for e in &self.ir.enums {
            if !needed_enums.contains(&e.schema_id) {
                continue;
            }
            let snake = &self.names.enum_snake[&e.schema_id];
            let ename = &self.names.enum_names[&e.schema_id];
            let vnames = &self.names.enum_variants[&e.schema_id];

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, slot: kelva::kbp::TaggedSlot, depth: usize, budget: &mut usize) -> Result<{props}::{ename}, kelva::transport::RpcDispatchError>"
                ),
                |w| {
                    emit_rpc_depth_and_budget_guard(w);
                    w.line_fmt(format_args!(
                        "let (variant_idx, payload_off) = rpc.read_tagged_enum(slot, {})?;",
                        e.schema_id
                    ));
                    w.block("match variant_idx", |w| {
                        for (v_idx, variant) in e.variants.iter().enumerate() {
                            let vname = &vnames[v_idx];
                            if variant.fields.is_empty() {
                                w.line_fmt(format_args!(
                                    "{v_idx} => Ok({props}::{ename}::{vname}),"
                                ));
                            } else {
                                let vfnames = self
                                    .names
                                    .enum_variant_fields(e.schema_id, v_idx)
                                    .unwrap_or(&[]);
                                w.block(&format!("{v_idx} =>"), |w| {
                                    w.block("if payload_off == 0", |w| {
                                        w.line(
                                            "return Err(kelva::transport::RpcDispatchError::BadRequest(\"null enum variant payload\".to_owned()));",
                                        );
                                    });
                                    w.line("let base_off = payload_off as usize;");
                                    w.block(
                                        "if base_off < rpc.value_buf_start() || !base_off.is_multiple_of(8)",
                                        |w| {
                                            w.line(
                                                "return Err(kelva::transport::RpcDispatchError::BadRequest(\"unaligned enum variant payload\".to_owned()));",
                                            );
                                        },
                                    );
                                    if variant.byte_size > 0 {
                                        w.line_fmt(format_args!(
                                            "let _ = rpc.read_slice(base_off, {})?;",
                                            variant.byte_size
                                        ));
                                    }
                                    w.block_suffix(
                                        &format!("Ok({props}::{ename}::{vname}"),
                                        ")",
                                        |w| {
                                            self.emit_rpc_decode_fields(
                                                w,
                                                &variant.fields,
                                                vfnames,
                                                FieldOwner::EnumVariant(e.schema_id, v_idx),
                                            );
                                        },
                                    );
                                });
                            }
                        }
                        w.line(
                            "other => Err(kelva::transport::RpcDispatchError::BadRequest(format!(\"unknown enum variant {other}\"))),",
                        );
                    });
                },
            );
            w.blank();
        }

        for u in &self.ir.unions {
            if !needed_unions.contains(&u.schema_id) {
                continue;
            }
            let snake = &self.names.union_snake[&u.schema_id];
            let uname = &self.names.union_names[&u.schema_id];
            let vnames = &self.names.union_variants[&u.schema_id];
            let has_i32 = u
                .variants
                .iter()
                .any(|&tid| self.ir.resolve_type(tid) == Some(IrType::I32));

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, slot: kelva::kbp::TaggedSlot, depth: usize, budget: &mut usize) -> Result<{props}::{uname}, kelva::transport::RpcDispatchError>"
                ),
                |w| {
                    emit_rpc_depth_and_budget_guard(w);
                    w.line("let __tag = slot.tag_kind();");
                    for (v_idx, &tid) in u.variants.iter().enumerate() {
                        let vname = &vnames[v_idx];
                        let Some(vty) = self.ir.resolve_type(tid) else {
                            continue;
                        };
                        let boxed = self.cyclic_union_variants.contains(&(u.schema_id, v_idx));
                        let raw_dec =
                            self.emit_rpc_decode_slot("slot", vty, "depth - 1", "budget", true);
                        let dec = if boxed {
                            format!("Box::new({raw_dec})")
                        } else {
                            raw_dec
                        };
                        match vty {
                            IrType::Bool => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Bool) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::I32 => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Int32OrUInt32) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::F64 => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Float64) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                                if !has_i32 {
                                    w.line_fmt(format_args!(
                                        "if __tag == Some(kelva::kbp::Tag::Int32OrUInt32) {{ return Ok({props}::{uname}::{vname}(f64::from(rpc.read_i32(slot)?))); }}"
                                    ));
                                }
                            }
                            IrType::I64 => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Int64OrBigInt) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Timestamp => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Timestamp) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Utf8Str | IrType::TrustedHtml => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Utf8Str) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Bytes => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Bytes) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::List(_) | IrType::Tuple(_) => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Array) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Map(_, _) => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Map) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Set(_) => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Set) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Struct(sid) => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Struct) && slot.meta == {sid} {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::TaggedEnum(sid) => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::TaggedEnum) && slot.meta == {sid} {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::ServerHandle { .. } => {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::ServerHandle) {{ return Ok({props}::{uname}::{vname}({dec})); }}"
                                ));
                            }
                            IrType::Option(_) | IrType::Union(_) => {}
                        }
                    }
                    w.line(
                        "Err(kelva::kbp::RpcError::UnionVariantMismatch { actual_tag: slot.tag }.into())",
                    );
                },
            );
            w.blank();
        }
    }

    fn emit_rpc_decode_fields(
        &self,
        w: &mut CodeWriter,
        fields: &[IrStructField],
        fnames: &[String],
        owner: FieldOwner,
    ) {
        for (idx, field) in fields.iter().enumerate() {
            let fname = &fnames[idx];
            let boxed = match owner {
                FieldOwner::Struct(sid) => self.cyclic_struct_fields.contains(&(sid, idx)),
                FieldOwner::EnumVariant(eid, v_idx) => {
                    self.cyclic_enum_fields.contains(&(eid, v_idx, idx))
                }
            };
            let pos_expr = if field.byte_offset == 0 {
                "base_off".to_owned()
            } else {
                format!("base_off + {}", field.byte_offset)
            };
            let dec = self.emit_rpc_decode_static_field(&pos_expr, field.ty, boxed);
            w.line_fmt(format_args!("{fname}: {dec},"));
        }
    }

    fn collect_referenced_schemas(
        &self,
        ty: IrType,
        structs: &mut HashSet<u16>,
        enums: &mut HashSet<u16>,
        unions: &mut HashSet<u16>,
    ) {
        match ty {
            IrType::Option(id) | IrType::List(id) | IrType::Set(id) => {
                if let Some(inner) = self.ir.resolve_type(id) {
                    self.collect_referenced_schemas(inner, structs, enums, unions);
                }
            }
            IrType::Map(k, v) => {
                if let Some(kt) = self.ir.resolve_type(k) {
                    self.collect_referenced_schemas(kt, structs, enums, unions);
                }
                if let Some(vt) = self.ir.resolve_type(v) {
                    self.collect_referenced_schemas(vt, structs, enums, unions);
                }
            }
            IrType::Tuple(sid) => {
                if let Some(schema) = self.ir.resolve_tuple(sid) {
                    for &tid in &schema.elements {
                        if let Some(et) = self.ir.resolve_type(tid) {
                            self.collect_referenced_schemas(et, structs, enums, unions);
                        }
                    }
                }
            }
            IrType::Union(sid) => {
                if unions.insert(sid)
                    && let Some(schema) = self.ir.resolve_union(sid)
                {
                    for &tid in &schema.variants {
                        if let Some(vt) = self.ir.resolve_type(tid) {
                            self.collect_referenced_schemas(vt, structs, enums, unions);
                        }
                    }
                }
            }
            IrType::Struct(sid) => {
                if structs.insert(sid)
                    && let Some(schema) = self.structs_by_id.get(&sid)
                {
                    for f in &schema.fields {
                        self.collect_referenced_schemas(f.ty, structs, enums, unions);
                    }
                }
            }
            IrType::TaggedEnum(sid) => {
                if enums.insert(sid)
                    && let Some(schema) = self.enums_by_id.get(&sid)
                {
                    for v in &schema.variants {
                        for f in &v.fields {
                            self.collect_referenced_schemas(f.ty, structs, enums, unions);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn emit_rpc_decode_static_field(&self, pos_expr: &str, ty: IrType, boxed: bool) -> String {
        match ty {
            IrType::Bool => format!("(rpc.read_arena_u8({pos_expr})? != 0)"),
            IrType::I32 => format!("rpc.read_arena_i32({pos_expr})?"),
            IrType::I64 | IrType::Timestamp => format!("rpc.read_arena_i64({pos_expr})?"),
            IrType::F64 => format!("rpc.read_arena_f64({pos_expr})?"),
            IrType::Struct(sid) => {
                if let Some(snake) = self.names.struct_snake.get(&sid) {
                    let wrap = if boxed { "Box::new(__val)" } else { "__val" };
                    format!(
                        "{{ let __off = rpc.read_arena_u32({pos_expr})? as usize; let __val = decode_{snake}_rpc(rpc, __off, depth - 1, budget)?; {wrap} }}"
                    )
                } else {
                    "()".to_owned()
                }
            }
            IrType::Option(inner_id)
                if matches!(self.ir.resolve_type(inner_id), Some(IrType::Struct(_))) =>
            {
                if let Some(IrType::Struct(sid)) = self.ir.resolve_type(inner_id)
                    && let Some(snake) = self.names.struct_snake.get(&sid)
                {
                    let wrap = if boxed {
                        "Some(Box::new(__val))"
                    } else {
                        "Some(__val)"
                    };
                    format!(
                        "{{ let __off = rpc.read_arena_u32({pos_expr})? as usize; if __off == 0 {{ None }} else {{ let __val = decode_{snake}_rpc(rpc, __off, depth - 1, budget)?; {wrap} }} }}"
                    )
                } else {
                    "None".to_owned()
                }
            }
            IrType::ServerHandle { .. } => {
                format!(
                    "{{ let __fslot = rpc.read_slot_at({pos_expr})?; let _ = rpc.read_server_handle(__fslot)?; kelva::SealedHandle::from_slot(__fslot) }}"
                )
            }
            IrType::Option(_) if boxed => {
                let inner = self.emit_rpc_decode_slot("__fslot", ty, "depth - 1", "budget", true);
                format!(
                    "{{ let __fslot = rpc.read_slot_at({pos_expr})?; ({inner}).map(Box::new) }}"
                )
            }
            other => {
                let inner =
                    self.emit_rpc_decode_slot("__fslot", other, "depth - 1", "budget", true);
                if boxed {
                    format!("{{ let __fslot = rpc.read_slot_at({pos_expr})?; Box::new({inner}) }}")
                } else {
                    format!("{{ let __fslot = rpc.read_slot_at({pos_expr})?; {inner} }}")
                }
            }
        }
    }

    fn emit_rpc_decode_slot(
        &self,
        slot_expr: &str,
        ty: IrType,
        depth_expr: &str,
        budget_expr: &str,
        handle_as_slot: bool,
    ) -> String {
        match ty {
            IrType::Bool => format!("rpc.read_bool({slot_expr})?"),
            IrType::I32 => format!("rpc.read_i32({slot_expr})?"),
            IrType::I64 => format!("rpc.read_i64({slot_expr})?"),
            IrType::F64 => format!("rpc.read_f64({slot_expr})?"),
            IrType::Timestamp => format!("rpc.read_timestamp({slot_expr})?"),
            IrType::Utf8Str => format!(
                "{{ let __s = rpc.read_str({slot_expr})?; kelva::transport::consume_rpc_budget({budget_expr}, __s.len() / 64 + 1)?; __s.to_owned() }}"
            ),
            IrType::TrustedHtml => format!(
                "{{ let __s = rpc.read_str({slot_expr})?; kelva::transport::consume_rpc_budget({budget_expr}, __s.len() / 64 + 1)?; kelva::TrustedHtml::from(__s.to_owned()) }}"
            ),
            IrType::Bytes => format!(
                "{{ let __b = rpc.read_bytes({slot_expr})?; kelva::transport::consume_rpc_budget({budget_expr}, __b.len() / 64 + 1)?; __b.to_vec() }}"
            ),
            IrType::ServerHandle { .. } => {
                if handle_as_slot {
                    format!(
                        "{{ let _ = rpc.read_server_handle({slot_expr})?; kelva::SealedHandle::from_slot({slot_expr}) }}"
                    )
                } else {
                    format!(
                        "{{ let (__mode, __bytes) = rpc.read_server_handle({slot_expr})?; kelva::transport::consume_rpc_budget({budget_expr}, __bytes.len() / 64 + 1)?; kelva::kbp::ServerHandle::<()>::new(__mode, __bytes.to_vec()) }}"
                    )
                }
            }
            IrType::Option(inner_id) => {
                if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
                    if let IrType::Struct(sid) = inner_ty
                        && let (Some(schema), Some(snake)) = (
                            self.structs_by_id.get(&sid),
                            self.names.struct_snake.get(&sid),
                        )
                    {
                        return format!(
                            "if kelva::kbp::RpcRequest::is_null({slot_expr}) || kelva::kbp::RpcRequest::is_undefined({slot_expr}) {{ None }} else if rpc.read_struct_bytes({slot_expr}, {sid}, {})?.is_none() {{ None }} else {{ Some(decode_{snake}_rpc(rpc, ({slot_expr}).payload as usize, {depth_expr}, {budget_expr})?) }}",
                            schema.byte_size
                        );
                    }
                    let inner_dec = self.emit_rpc_decode_slot(
                        slot_expr,
                        inner_ty,
                        depth_expr,
                        budget_expr,
                        handle_as_slot,
                    );
                    format!(
                        "if kelva::kbp::RpcRequest::is_null({slot_expr}) || kelva::kbp::RpcRequest::is_undefined({slot_expr}) {{ None }} else {{ Some({inner_dec}) }}"
                    )
                } else {
                    "None".to_owned()
                }
            }
            IrType::List(elem_id) => {
                if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                    let elem_dec = self.emit_rpc_decode_slot(
                        "__item_slot",
                        elem_ty,
                        "__next_depth",
                        budget_expr,
                        handle_as_slot,
                    );
                    emit_rpc_decode_collection(
                        slot_expr,
                        depth_expr,
                        budget_expr,
                        "read_slot_array",
                        "Vec::with_capacity(__col.len() as usize)",
                        "__item_slot",
                        &format!("__out.push({elem_dec});"),
                    )
                } else {
                    "Vec::new()".to_owned()
                }
            }
            IrType::Map(k_id, v_id) => {
                if let (Some(k_ty), Some(v_ty)) =
                    (self.ir.resolve_type(k_id), self.ir.resolve_type(v_id))
                {
                    let k_dec = self.emit_rpc_decode_slot(
                        "__k_slot",
                        k_ty,
                        "__next_depth",
                        budget_expr,
                        handle_as_slot,
                    );
                    let v_dec = self.emit_rpc_decode_slot(
                        "__v_slot",
                        v_ty,
                        "__next_depth",
                        budget_expr,
                        handle_as_slot,
                    );
                    emit_rpc_decode_collection(
                        slot_expr,
                        depth_expr,
                        budget_expr,
                        "read_map",
                        "std::collections::BTreeMap::new()",
                        "(__k_slot, __v_slot)",
                        &format!("__out.insert({k_dec}, {v_dec});"),
                    )
                } else {
                    "std::collections::BTreeMap::new()".to_owned()
                }
            }
            IrType::Set(elem_id) => {
                if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                    let elem_dec = self.emit_rpc_decode_slot(
                        "__item_slot",
                        elem_ty,
                        "__next_depth",
                        budget_expr,
                        handle_as_slot,
                    );
                    emit_rpc_decode_collection(
                        slot_expr,
                        depth_expr,
                        budget_expr,
                        "read_set",
                        "std::collections::BTreeSet::new()",
                        "__item_slot",
                        &format!("__out.insert({elem_dec});"),
                    )
                } else {
                    "std::collections::BTreeSet::new()".to_owned()
                }
            }
            IrType::Struct(sid) => {
                if let (Some(schema), Some(snake)) = (
                    self.structs_by_id.get(&sid),
                    self.names.struct_snake.get(&sid),
                ) {
                    format!(
                        "{{ if rpc.read_struct_bytes({slot_expr}, {sid}, {})?.is_none() {{ return Err(kelva::transport::RpcDispatchError::BadRequest(\"null struct payload\".to_owned())); }} decode_{snake}_rpc(rpc, ({slot_expr}).payload as usize, {depth_expr}, {budget_expr})? }}",
                        schema.byte_size
                    )
                } else {
                    "()".to_owned()
                }
            }
            IrType::TaggedEnum(sid) => {
                if let Some(snake) = self.names.enum_snake.get(&sid) {
                    format!("decode_{snake}_rpc(rpc, {slot_expr}, {depth_expr}, {budget_expr})?")
                } else {
                    "()".to_owned()
                }
            }
            IrType::Tuple(sid) => {
                let Some(schema) = self.ir.resolve_tuple(sid) else {
                    return "()".to_owned();
                };
                let len = schema.elements.len();
                if len == 0 {
                    return format!("{{ let _ = rpc.read_tuple({slot_expr}, 0)?; () }}");
                }
                let mut stmts = String::new();
                let mut vars = Vec::with_capacity(len);
                for (idx, &elem_id) in schema.elements.iter().enumerate() {
                    let elem_dec = self.ir.resolve_type(elem_id).map_or_else(
                        || "()".to_owned(),
                        |elem_ty| {
                            self.emit_rpc_decode_slot(
                                &format!("__tup_slot_{idx}"),
                                elem_ty,
                                "__next_depth",
                                budget_expr,
                                handle_as_slot,
                            )
                        },
                    );
                    let _ = write!(
                        stmts,
                        " let __tup_slot_{idx} = __tup.get({idx}).ok_or(kelva::kbp::RpcError::Truncated)?; let __tup_v_{idx} = {elem_dec};"
                    );
                    vars.push(format!("__tup_v_{idx}"));
                }
                let tup_expr = if vars.len() == 1 {
                    format!("({},)", vars[0])
                } else {
                    format!("({})", vars.join(", "))
                };
                format!(
                    "{{ let __cur_depth: usize = {depth_expr}; if __cur_depth == 0 {{ return Err(kelva::transport::RpcDispatchError::BadRequest(\"RPC decode depth exceeded\".to_owned())); }} let __next_depth = __cur_depth - 1; let __tup = rpc.read_tuple({slot_expr}, {len})?; kelva::transport::consume_rpc_budget({budget_expr}, {len} + 1)?;{stmts} {tup_expr} }}"
                )
            }
            IrType::Union(sid) => {
                if let Some(snake) = self.names.union_snake.get(&sid) {
                    format!("decode_{snake}_rpc(rpc, {slot_expr}, {depth_expr}, {budget_expr})?")
                } else {
                    "()".to_owned()
                }
            }
        }
    }
}

fn emit_rpc_depth_and_budget_guard(w: &mut CodeWriter) {
    w.block("if depth == 0", |w| {
        w.line(
            "return Err(kelva::transport::RpcDispatchError::BadRequest(\"RPC decode depth exceeded\".to_owned()));",
        );
    });
    w.line("kelva::transport::consume_rpc_budget(budget, 1)?;");
}

fn emit_rpc_decode_collection(
    slot_expr: &str,
    depth_expr: &str,
    budget_expr: &str,
    read_method: &str,
    init_expr: &str,
    item_pat: &str,
    insert_stmt: &str,
) -> String {
    format!(
        "{{ let __cur_depth: usize = {depth_expr}; if __cur_depth == 0 {{ return Err(kelva::transport::RpcDispatchError::BadRequest(\"RPC decode depth exceeded\".to_owned())); }} let __next_depth = __cur_depth - 1; let __col = rpc.{read_method}({slot_expr})?; kelva::transport::consume_rpc_budget({budget_expr}, (__col.len() as usize).saturating_add(1))?; let mut __out = {init_expr}; for __i in 0..(__col.len() as usize) {{ let {item_pat} = __col.get(__i).ok_or(kelva::kbp::RpcError::Truncated)?; {insert_stmt} }} __out }}"
    )
}
