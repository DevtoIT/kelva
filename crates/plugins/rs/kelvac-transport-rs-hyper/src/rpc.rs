use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use kelvac_ir::{IrStructField, IrType};
use kelvac_rs_common::{
    ActionLocalTypeDef, ActionSourceMeta, ActionTypeSpec, CodeWriter, ServerHandleEncodeMode,
    collect_referenced_schemas, emit_encode_slot_expr, emit_enum_type_def, emit_struct_type_def,
    emit_union_type_def,
};

use crate::emit::HyperTransportEmitter;
use crate::plan::{ModulePlans, RpcPlan};

#[derive(Clone, Copy)]
enum FieldOwner {
    Struct(u16),
    EnumVariant(u16, usize),
}

impl HyperTransportEmitter<'_> {
    pub(crate) fn emit_rpc_input_schema_defs(&self, w: &mut CodeWriter) {
        let fmt_field = |ty, boxed| self.rpc_input_field_type(ty, boxed);
        for (&sid, in_name) in &self.rpc_in_struct_names {
            if let Some(s) = self.structs_by_id.get(&sid) {
                emit_struct_type_def(
                    w,
                    s,
                    in_name,
                    &self.names.struct_fields[&sid],
                    &self.cyclic_struct_fields,
                    fmt_field,
                );
            }
        }
        for (&eid, in_name) in &self.rpc_in_enum_names {
            if let Some(e) = self.enums_by_id.get(&eid) {
                emit_enum_type_def(
                    w,
                    e,
                    in_name,
                    &self.names,
                    &self.cyclic_enum_fields,
                    fmt_field,
                );
            }
        }
        for (&uid, in_name) in &self.rpc_in_union_names {
            if let Some(u) = self.ir.resolve_union(uid) {
                emit_union_type_def(
                    w,
                    self.ir,
                    u,
                    in_name,
                    &self.names.union_variants[&uid],
                    &self.cyclic_union_variants,
                    fmt_field,
                );
            }
        }
    }

    pub(crate) fn emit_rpc_dispatch(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        let views = &self.views_module;
        let app_bound = if plans.has_method_actions {
            "__KelvaActions"
        } else {
            "Routes"
        };

        emit_rpc_runtime_helpers(w);

        w.line_fmt(format_args!(
            "async fn dispatch_kelva_rpc<App: {app_bound}>("
        ));
        w.indent();
        w.line("req: kelva::http::Request<kelva_hyper::Incoming>,");
        w.line("handlers: std::sync::Arc<App>,");
        w.line("handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,");
        w.line("assets: &kelva::AssetConfig,");
        w.dedent();
        w.block(
            ") -> kelva::http::Response<kelva::transport::SsrStreamBody>",
            |w| {
                w.line_fmt(format_args!(
                    "let config = kelva::transport::RpcConfig::new({views}::BUILD_HASH).with_secure_cookie(SECURE_COOKIE);"
                ));

                w.block(
                    "if kelva::transport::is_urlencoded_form_rpc(req.headers())",
                    |w| {
                        self.emit_urlencoded_form_rpc_branch(w, plans);
                    },
                );

                w.line(
                    "let __reval_slot: std::sync::Arc<std::sync::Mutex<Option<(String, kelva::http::HeaderMap, Vec<u8>)>>> = std::sync::Arc::new(std::sync::Mutex::new(None));",
                );
                w.line("let __reval_slot_inner = std::sync::Arc::clone(&__reval_slot);");
                w.line("let __reval_handlers = std::sync::Arc::clone(&handlers);");
                w.line("let __reval_codec = std::sync::Arc::clone(&handle_codec);");

                w.block_suffix(
                    "let mut __rpc_resp = kelva::transport::dispatch_rpc(req, config, handle_codec, async move |rpc, __req_ctx|",
                    ").await;",
                    |w| {
                        w.line("let _ = (&handlers, &__req_ctx);");
                        w.line("let rpc = &rpc;");
                        w.line("let mut __rpc_budget: usize = MAX_RPC_DECODE_BUDGET;");
                        w.block_suffix(
                            "let __kbp_res: Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError> = (async",
                            ").await;",
                            |w| {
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
                                                let pspec = plan
                                                    .action_meta
                                                    .as_ref()
                                                    .and_then(|m| m.param_specs.get(idx));
                                                let dec = self.emit_rpc_decode_slot_with_spec(
                                                    &format!("__slot_{idx}"),
                                                    *pty,
                                                    pspec,
                                                    "MAX_RPC_DECODE_DEPTH",
                                                    "&mut __rpc_budget",
                                                    false,
                                                );
                                                w.line_fmt(format_args!("let {pname} = {dec};"));
                                            }

                                            self.emit_invoke_rpc_plan(w, plan);
                                        });
                                    }
                                    w.line(
                                        "_ => Err(kelva::transport::RpcDispatchError::NotFound),",
                                    );
                                });
                            },
                        );

                        w.lines(
                            r"if let Ok(ref __kbp) = __kbp_res {
    let __target = match __req_ctx.mutation_effect() {
        Some(kelva::RpcMutationEffect::Revalidate) => __req_ctx.headers().get(kelva::transport::ROUTE_REQUEST_HEADER).and_then(|__v| __v.to_str().ok()).and_then(kelva::transport::sanitize_revalidation_path),
        Some(kelva::RpcMutationEffect::RevalidatePath(__p)) => kelva::transport::sanitize_revalidation_path(__p),
        _ => None,
    };
    if let Some(__path) = __target {
        let _ = __req_ctx.take_mutation_effect();
        if let Ok(mut __guard) = __reval_slot_inner.lock() {
            *__guard = Some((__path, __req_ctx.headers().clone(), __kbp.clone().into_bytes()));
        }
    }
}
__kbp_res",
                        );
                    },
                );

                w.lines(
                    r#"let __reval_info = __reval_slot.lock().ok().and_then(|mut __g| __g.take());
if let Some((__reval_path, __orig_headers, __rpc_frame)) = __reval_info && __rpc_resp.status().is_success() && let Ok(__reval_uri) = __reval_path.parse::<kelva::http::Uri>() {
    let mut __synth_headers = kelva::transport::build_reval_stream_headers(&__orig_headers, __rpc_resp.headers());
    let _ = &mut __synth_headers;
    let __route_resp = dispatch_route_inner(false, __reval_uri, __synth_headers, __reval_handlers, __reval_codec, assets).await;
    if __route_resp.status().is_redirection() {
        if let Some(__loc) = __route_resp.headers().get(kelva::http::header::LOCATION).cloned() {
            __rpc_resp.headers_mut().insert(kelva::http::HeaderName::from_static(kelva::transport::REDIRECT_RESPONSE_HEADER), __loc);
        }
        for __sc in __route_resp.headers().get_all(kelva::http::header::SET_COOKIE) {
            __rpc_resp.headers_mut().append(kelva::http::header::SET_COOKIE, __sc.clone());
        }
        return __rpc_resp;
    }
    if __route_resp.status().is_success() && __route_resp.headers().get(kelva::http::header::CONTENT_ENCODING).is_none() && __route_resp.headers().get(kelva::http::header::CONTENT_TYPE).and_then(|__v| __v.to_str().ok()).is_some_and(|__ct| __ct.starts_with(kelva::transport::CONTENT_TYPE_KELVA_STREAM)) {
        let __rpc_chunk = kelva::ssr::encode_chunk(kelva::ssr::StreamChunkKind::RpcValue, 0, 0, &__rpc_frame);
        let mut __merged = __route_resp.map(|__body| __body.prepend_bytes(__rpc_chunk));
        __merged.headers_mut().remove(kelva::http::header::CONTENT_LENGTH);
        __merged.headers_mut().insert(kelva::http::HeaderName::from_static(kelva::transport::REVALIDATED_RESPONSE_HEADER), kelva::http::HeaderValue::from_static("1"));
        if let Ok(__path_hv) = kelva::http::HeaderValue::from_str(&__reval_path) {
            __merged.headers_mut().insert(kelva::http::HeaderName::from_static(kelva::transport::REVALIDATED_PATH_RESPONSE_HEADER), __path_hv);
        }
        __merged.headers_mut().insert(kelva::http::header::CACHE_CONTROL, kelva::http::HeaderValue::from_static("no-store"));
        let __route_cookies: Vec<kelva::http::HeaderValue> = __merged.headers().get_all(kelva::http::header::SET_COOKIE).iter().cloned().collect();
        __merged.headers_mut().remove(kelva::http::header::SET_COOKIE);
        let __merged_existing: std::collections::HashSet<kelva::http::HeaderName> = __merged.headers().keys().cloned().collect();
        for (__hname, __hval) in __rpc_resp.headers() {
            if *__hname == kelva::http::header::SET_COOKIE {
                __merged.headers_mut().append(__hname.clone(), __hval.clone());
            } else if *__hname != kelva::http::header::CONTENT_TYPE && *__hname != kelva::http::header::CONTENT_LENGTH && *__hname != kelva::http::header::CACHE_CONTROL && !__merged_existing.contains(__hname) {
                __merged.headers_mut().append(__hname.clone(), __hval.clone());
            }
        }
        for __rc in __route_cookies {
            __merged.headers_mut().append(kelva::http::header::SET_COOKIE, __rc);
        }
        return __merged;
    }
}
__rpc_resp"#,
                );
            },
        );
        w.blank();
    }

    fn emit_urlencoded_form_rpc_branch(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        w.block_suffix(
            "return kelva::transport::dispatch_form_rpc(req, config, handle_codec, async move |__rpc_id, __form_pairs, __req_ctx|",
            ").await;",
            |w| {
                w.line("let _ = (&handlers, __form_pairs, &__req_ctx);");
                w.block("match __rpc_id", |w| {
                    for plan in &plans.rpc_plans {
                        w.block(&format!("{} =>", plan.rpc.rpc_id), |w| {
                            if !plan
                                .rpc
                                .params
                                .iter()
                                .all(|(_, pty)| self.is_form_decodable_type(*pty))
                            {
                                w.line(
                                    "Err(kelva::transport::RpcDispatchError::BadRequest(\"endpoint parameters do not support urlencoded form submission\".to_owned()))",
                                );
                                return;
                            }
                            for (idx, ((raw_pname, pty), pname)) in plan
                                .rpc
                                .params
                                .iter()
                                .zip(plan.param_names.iter())
                                .enumerate()
                            {
                                let pspec = plan
                                    .action_meta
                                    .as_ref()
                                    .and_then(|m| m.param_specs.get(idx));
                                let local_types =
                                    plan.action_meta.as_ref().map(|m| &m.local_types);
                                let form_dec = self.emit_form_param_decode(
                                    raw_pname,
                                    None,
                                    *pty,
                                    pspec,
                                    local_types,
                                );
                                w.line_fmt(format_args!("let {pname} = {form_dec};"));
                            }
                            w.block_suffix(
                                "let __kbp_res: Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError> = (async",
                                ").await;",
                                |w| {
                                    self.emit_invoke_rpc_plan(w, plan);
                                },
                            );
                            w.line("__kbp_res.map(|_| ())");
                        });
                    }
                    w.line("_ => Err(kelva::transport::RpcDispatchError::NotFound),");
                });
            },
        );
    }

    fn emit_invoke_rpc_plan(&self, w: &mut CodeWriter, plan: &RpcPlan<'_>) {
        if let (Some(action_idx), Some(meta)) = (plan.action_idx, &plan.action_meta) {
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
                &self.props_module,
                "",
                false,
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
            None,
            &BTreeMap::new(),
            "kelva",
            &self.views_module,
            &self.props_module,
            "",
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_action_call_and_encode(
        &self,
        w: &mut CodeWriter,
        plan: &RpcPlan<'_>,
        meta: &ActionSourceMeta,
        target: &str,
        kelva_path: &str,
        views_path: &str,
        props_path: &str,
        transport_prefix: &str,
        in_bind_app: bool,
    ) {
        let mut in_local_ir = BTreeMap::new();
        for ((_, pty), spec) in plan.rpc.params.iter().zip(meta.param_specs.iter()) {
            self.collect_local_type_ir_map(*pty, spec, &meta.local_types, &mut in_local_ir);
        }
        let in_fn_ids = self.emit_local_conv_in_fns(
            w,
            &in_local_ir,
            &meta.local_types,
            kelva_path,
            transport_prefix,
            in_bind_app,
        );

        let mut call_args = Vec::with_capacity(plan.param_names.len() + 1);
        for (idx, ((_, pty), pname)) in plan
            .rpc
            .params
            .iter()
            .zip(plan.param_names.iter())
            .enumerate()
        {
            if let Some(spec) = meta.param_specs.get(idx) {
                match spec {
                    ActionTypeSpec::BorrowStr | ActionTypeSpec::BorrowBytes => {
                        call_args.push(format!("&{pname}"));
                    }
                    ActionTypeSpec::Borrow(inner) => {
                        let conv = self.emit_convert_arg_in(
                            pname,
                            *pty,
                            inner,
                            &in_fn_ids,
                            kelva_path,
                            transport_prefix,
                            0,
                        );
                        let bind_var = format!("__conv_arg_{idx}");
                        w.line_fmt(format_args!("let {bind_var} = {conv};"));
                        call_args.push(format!("&{bind_var}"));
                    }
                    other => {
                        let conv = self.emit_convert_arg_in(
                            pname,
                            *pty,
                            other,
                            &in_fn_ids,
                            kelva_path,
                            transport_prefix,
                            0,
                        );
                        let bind_var = format!("__conv_arg_{idx}");
                        w.line_fmt(format_args!("let {bind_var} = {conv};"));
                        call_args.push(bind_var);
                    }
                }
            } else {
                let legacy = match meta.params.get(idx).map(String::as_str) {
                    Some("handle_val") => format!("{pname}.cast()"),
                    Some("handle_ref") => format!("&{pname}.cast()"),
                    Some("opt_handle_val") => format!("{pname}.map(|__h| __h.cast())"),
                    Some("vec_handle_val") => {
                        format!("{pname}.into_iter().map(|__h| __h.cast()).collect()")
                    }
                    Some("str_ref" | "bytes_ref" | "ref") => format!("&{pname}"),
                    _ => pname.clone(),
                };
                call_args.push(legacy);
            }
        }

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
                "let __raw_ret = ({call_expr}).map_err({kelva_path}::transport::RpcDispatchError::from)?;"
            ));
        } else {
            w.line_fmt(format_args!("let __raw_ret = {call_expr};"));
        }

        if plan.rpc.ret_ty == IrType::Unit {
            w.line("let _ = __raw_ret;");
            w.line_fmt(format_args!(
                "let mut kbp = {kelva_path}::kbp::KbpBuilder::new(0, {views_path}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "kbp.alloc_signal({kelva_path}::kbp::TaggedSlot::null());"
            ));
            w.line("Ok(kbp)");
            return;
        }

        if plan.rpc.ret_ty == IrType::I64
            && matches!(
                meta.ret_spec.as_ref(),
                Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize)
            )
        {
            w.line_fmt(format_args!(
                "let mut kbp = {kelva_path}::kbp::KbpBuilder::new(0, {views_path}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "let __ret_slot = {transport_prefix}__encode_rpc_u64(&mut kbp, __raw_ret as u64);"
            ));
            w.line("kbp.alloc_signal(__ret_slot);");
            w.line("Ok(kbp)");
            return;
        }

        w.line("let __ret = __raw_ret;");
        self.emit_rpc_return_encode(
            w,
            plan.rpc.ret_ty,
            meta.ret_spec.as_ref(),
            &meta.local_types,
            kelva_path,
            views_path,
            props_path,
            transport_prefix,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_rpc_return_encode(
        &self,
        w: &mut CodeWriter,
        ret_ty: IrType,
        ret_spec: Option<&ActionTypeSpec>,
        local_types: &BTreeMap<String, ActionLocalTypeDef>,
        kelva_path: &str,
        views_path: &str,
        props_path: &str,
        transport_prefix: &str,
    ) {
        w.line_fmt(format_args!(
            "let mut kbp = {kelva_path}::kbp::KbpBuilder::new(0, {views_path}::BUILD_HASH);"
        ));
        if ret_ty == IrType::Unit {
            w.line("let _ = &__ret;");
            w.line_fmt(format_args!(
                "kbp.alloc_signal({kelva_path}::kbp::TaggedSlot::null());"
            ));
            w.line("Ok(kbp)");
            return;
        }
        if let Some(spec) = ret_spec
            && !spec_is_identity(spec)
        {
            let mut out_local_ir = BTreeMap::new();
            self.collect_local_type_ir_map(ret_ty, spec, local_types, &mut out_local_ir);
            let out_fn_ids = self.emit_local_conv_out_fns(
                w,
                &out_local_ir,
                local_types,
                kelva_path,
                props_path,
                transport_prefix,
            );
            let conv = self.emit_convert_ret_out(
                "__ret",
                ret_ty,
                spec,
                &out_fn_ids,
                "(&mut kbp)",
                kelva_path,
                transport_prefix,
                false,
                0,
            );
            w.line_fmt(format_args!("let __ret = {conv};"));
        }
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

    fn collect_local_type_ir_map(
        &self,
        ir_ty: IrType,
        spec: &ActionTypeSpec,
        local_types: &BTreeMap<String, ActionLocalTypeDef>,
        out: &mut BTreeMap<String, IrType>,
    ) {
        match spec {
            ActionTypeSpec::Borrow(inner) => {
                self.collect_local_type_ir_map(ir_ty, inner, local_types, out);
            }
            ActionTypeSpec::Option(inner) => {
                if let IrType::Option(id) = ir_ty
                    && let Some(inner_ty) = self.ir.resolve_type(id)
                {
                    self.collect_local_type_ir_map(inner_ty, inner, local_types, out);
                }
            }
            ActionTypeSpec::Vec(inner) => {
                if let IrType::List(id) = ir_ty
                    && let Some(inner_ty) = self.ir.resolve_type(id)
                {
                    self.collect_local_type_ir_map(inner_ty, inner, local_types, out);
                }
            }
            ActionTypeSpec::BTreeSet(inner) | ActionTypeSpec::HashSet(inner) => {
                if let IrType::Set(id) = ir_ty
                    && let Some(inner_ty) = self.ir.resolve_type(id)
                {
                    self.collect_local_type_ir_map(inner_ty, inner, local_types, out);
                }
            }
            ActionTypeSpec::BTreeMap(k_spec, v_spec) | ActionTypeSpec::HashMap(k_spec, v_spec) => {
                if let IrType::Map(k_id, v_id) = ir_ty {
                    if let Some(k_ty) = self.ir.resolve_type(k_id) {
                        self.collect_local_type_ir_map(k_ty, k_spec, local_types, out);
                    }
                    if let Some(v_ty) = self.ir.resolve_type(v_id) {
                        self.collect_local_type_ir_map(v_ty, v_spec, local_types, out);
                    }
                }
            }
            ActionTypeSpec::Tuple(elem_specs) => {
                if let IrType::Tuple(sid) = ir_ty
                    && let Some(schema) = self.ir.resolve_tuple(sid)
                {
                    for (&eid, espec) in schema.elements.iter().zip(elem_specs.iter()) {
                        if let Some(ety) = self.ir.resolve_type(eid) {
                            self.collect_local_type_ir_map(ety, espec, local_types, out);
                        }
                    }
                }
            }
            ActionTypeSpec::LocalType(key) => {
                if out.contains_key(key) {
                    return;
                }
                let Some(def) = local_types.get(key) else {
                    return;
                };
                out.insert(key.clone(), ir_ty);
                match (def, ir_ty) {
                    (ActionLocalTypeDef::Struct { fields, .. }, IrType::Struct(sid)) => {
                        if let Some(schema) = self.structs_by_id.get(&sid) {
                            for ((_, fspec), ir_field) in fields.iter().zip(schema.fields.iter()) {
                                self.collect_local_type_ir_map(
                                    ir_field.ty,
                                    fspec,
                                    local_types,
                                    out,
                                );
                            }
                        }
                    }
                    (ActionLocalTypeDef::Enum { variants, .. }, IrType::TaggedEnum(eid)) => {
                        if let Some(schema) = self.enums_by_id.get(&eid) {
                            for ((_, vfields), ir_var) in
                                variants.iter().zip(schema.variants.iter())
                            {
                                for ((_, fspec), ir_field) in
                                    vfields.iter().zip(ir_var.fields.iter())
                                {
                                    self.collect_local_type_ir_map(
                                        ir_field.ty,
                                        fspec,
                                        local_types,
                                        out,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn build_local_conv_fn_ids(
        &self,
        local_ir: &BTreeMap<String, IrType>,
        local_types: &BTreeMap<String, ActionLocalTypeDef>,
    ) -> BTreeMap<String, usize> {
        let mut fn_ids = BTreeMap::new();
        for (key, &ir_ty) in local_ir {
            let valid = match (local_types.get(key), ir_ty) {
                (Some(ActionLocalTypeDef::Struct { .. }), IrType::Struct(sid)) => {
                    self.structs_by_id.contains_key(&sid)
                }
                (Some(ActionLocalTypeDef::Enum { .. }), IrType::TaggedEnum(eid)) => {
                    self.enums_by_id.contains_key(&eid)
                }
                _ => false,
            };
            if valid {
                let idx = fn_ids.len();
                fn_ids.insert(key.clone(), idx);
            }
        }
        fn_ids
    }

    #[allow(clippy::too_many_arguments)]
    fn build_conv_field_parts(
        &self,
        spec_fields: &[(String, ActionTypeSpec)],
        ir_fields: &[IrStructField],
        gen_fnames: &[String],
        var_prefix: &str,
        owner: FieldOwner,
        dir: ConvDir<'_>,
        kelva_path: &str,
        transport_prefix: &str,
    ) -> (String, String) {
        let is_in = matches!(dir, ConvDir::In { .. });
        let (mut pats, mut inits) = (
            Vec::with_capacity(spec_fields.len()),
            Vec::with_capacity(spec_fields.len()),
        );
        for (idx, ((local_fname, fspec), ir_field)) in
            spec_fields.iter().zip(ir_fields.iter()).enumerate()
        {
            let gen_fname = &gen_fnames[idx];
            let fvar = format!("{var_prefix}{idx}");
            let boxed = match owner {
                FieldOwner::Struct(sid) => self.cyclic_struct_fields.contains(&(sid, idx)),
                FieldOwner::EnumVariant(eid, v_idx) => {
                    self.cyclic_enum_fields.contains(&(eid, v_idx, idx))
                }
            };
            if is_in {
                pats.push(format!("{gen_fname}: {fvar}"));
                let unboxed = unbox_conv_expr(&fvar, ir_field.ty, boxed);
                let conv = self.emit_convert_value(
                    &unboxed,
                    ir_field.ty,
                    fspec,
                    dir,
                    kelva_path,
                    transport_prefix,
                    0,
                );
                inits.push(format!("{local_fname}: {conv}"));
            } else {
                pats.push(format!("{local_fname}: {fvar}"));
                let conv = self.emit_convert_value(
                    &fvar,
                    ir_field.ty,
                    fspec,
                    dir,
                    kelva_path,
                    transport_prefix,
                    0,
                );
                let final_expr = box_conv_expr(conv, ir_field.ty, boxed);
                inits.push(format!("{gen_fname}: {final_expr}"));
            }
        }
        (pats.join(", "), inits.join(", "))
    }

    fn emit_local_conv_in_fns(
        &self,
        w: &mut CodeWriter,
        local_ir: &BTreeMap<String, IrType>,
        local_types: &BTreeMap<String, ActionLocalTypeDef>,
        kelva_path: &str,
        transport_prefix: &str,
        in_bind_app: bool,
    ) -> BTreeMap<String, usize> {
        let fn_ids = self.build_local_conv_fn_ids(local_ir, local_types);
        let dir = ConvDir::In { fn_ids: &fn_ids };
        for (key, &fn_idx) in &fn_ids {
            let ir_ty = local_ir[key];
            let src_ty = if in_bind_app {
                self.bind_app_rpc_input_type(ir_ty)
            } else {
                self.rpc_input_type(ir_ty)
            };
            match (&local_types[key], ir_ty) {
                (ActionLocalTypeDef::Struct { rust_path, fields }, IrType::Struct(sid)) => {
                    let schema = self.structs_by_id[&sid];
                    w.block(
                        &format!(
                            "fn __conv_in_{fn_idx}(__v: {src_ty}) -> ::core::result::Result<{rust_path}, {kelva_path}::transport::RpcDispatchError>"
                        ),
                        |w| {
                            if fields.is_empty() || schema.fields.is_empty() {
                                w.line("let _ = __v;");
                                w.line_fmt(format_args!("Ok({rust_path} {{}})"));
                                return;
                            }
                            let (pat, init) = self.build_conv_field_parts(
                                fields,
                                &schema.fields,
                                &self.names.struct_fields[&sid],
                                "__sf_",
                                FieldOwner::Struct(sid),
                                dir,
                                kelva_path,
                                transport_prefix,
                            );
                            w.line_fmt(format_args!("let {src_ty} {{ {pat} }} = __v;"));
                            w.line_fmt(format_args!("Ok({rust_path} {{ {init} }})"));
                        },
                    );
                }
                (
                    ActionLocalTypeDef::Enum {
                        rust_path,
                        variants,
                    },
                    IrType::TaggedEnum(eid),
                ) => {
                    let schema = self.enums_by_id[&eid];
                    let src_vnames = &self.names.enum_variants[&eid];
                    w.block(
                        &format!(
                            "fn __conv_in_{fn_idx}(__v: {src_ty}) -> ::core::result::Result<{rust_path}, {kelva_path}::transport::RpcDispatchError>"
                        ),
                        |w| {
                            w.block("match __v", |w| {
                                for (v_idx, ((dst_vname, vfields), ir_var)) in
                                    variants.iter().zip(schema.variants.iter()).enumerate()
                                {
                                    let src_vname = &src_vnames[v_idx];
                                    if vfields.is_empty() || ir_var.fields.is_empty() {
                                        w.line_fmt(format_args!(
                                            "{src_ty}::{src_vname} => Ok({rust_path}::{dst_vname}),"
                                        ));
                                    } else {
                                        let vfnames = self
                                            .names
                                            .enum_variant_fields(eid, v_idx)
                                            .unwrap_or(&[]);
                                        let (pat, init) = self.build_conv_field_parts(
                                            vfields,
                                            &ir_var.fields,
                                            vfnames,
                                            &format!("__ef_{v_idx}_"),
                                            FieldOwner::EnumVariant(eid, v_idx),
                                            dir,
                                            kelva_path,
                                            transport_prefix,
                                        );
                                        w.line_fmt(format_args!(
                                            "{src_ty}::{src_vname} {{ {pat} }} => Ok({rust_path}::{dst_vname} {{ {init} }}),"
                                        ));
                                    }
                                }
                            });
                        },
                    );
                }
                _ => {}
            }
        }
        fn_ids
    }

    fn emit_local_conv_out_fns(
        &self,
        w: &mut CodeWriter,
        local_ir: &BTreeMap<String, IrType>,
        local_types: &BTreeMap<String, ActionLocalTypeDef>,
        kelva_path: &str,
        props_path: &str,
        transport_prefix: &str,
    ) -> BTreeMap<String, usize> {
        let fn_ids = self.build_local_conv_fn_ids(local_ir, local_types);
        let dir = ConvDir::Out {
            fn_ids: &fn_ids,
            kbp_expr: "__kbp",
            in_props_aggregate: true,
        };
        for (key, &fn_idx) in &fn_ids {
            let ir_ty = local_ir[key];
            match (&local_types[key], ir_ty) {
                (ActionLocalTypeDef::Struct { rust_path, fields }, IrType::Struct(sid)) => {
                    let schema = self.structs_by_id[&sid];
                    let dst_name = format!("{props_path}::{}", self.names.struct_names[&sid]);
                    w.block(
                        &format!(
                            "fn __conv_out_{fn_idx}(__v: {rust_path}, __kbp: &mut {kelva_path}::kbp::KbpBuilder) -> ::core::result::Result<{dst_name}, {kelva_path}::transport::RpcDispatchError>"
                        ),
                        |w| {
                            w.line("let _ = __kbp;");
                            if fields.is_empty() || schema.fields.is_empty() {
                                w.line("let _ = __v;");
                                w.line_fmt(format_args!("Ok({dst_name} {{}})"));
                                return;
                            }
                            let (pat, init) = self.build_conv_field_parts(
                                fields,
                                &schema.fields,
                                &self.names.struct_fields[&sid],
                                "__rsf_",
                                FieldOwner::Struct(sid),
                                dir,
                                kelva_path,
                                transport_prefix,
                            );
                            w.line_fmt(format_args!("let {rust_path} {{ {pat} }} = __v;"));
                            w.line_fmt(format_args!("Ok({dst_name} {{ {init} }})"));
                        },
                    );
                }
                (
                    ActionLocalTypeDef::Enum {
                        rust_path,
                        variants,
                    },
                    IrType::TaggedEnum(eid),
                ) => {
                    let schema = self.enums_by_id[&eid];
                    let dst_ename = format!("{props_path}::{}", self.names.enum_names[&eid]);
                    let dst_vnames = &self.names.enum_variants[&eid];
                    w.block(
                        &format!(
                            "fn __conv_out_{fn_idx}(__v: {rust_path}, __kbp: &mut {kelva_path}::kbp::KbpBuilder) -> ::core::result::Result<{dst_ename}, {kelva_path}::transport::RpcDispatchError>"
                        ),
                        |w| {
                            w.line("let _ = __kbp;");
                            w.block("match __v", |w| {
                                for (v_idx, ((src_vname, vfields), ir_var)) in
                                    variants.iter().zip(schema.variants.iter()).enumerate()
                                {
                                    let dst_vname = &dst_vnames[v_idx];
                                    if vfields.is_empty() || ir_var.fields.is_empty() {
                                        w.line_fmt(format_args!(
                                            "{rust_path}::{src_vname} => Ok({dst_ename}::{dst_vname}),"
                                        ));
                                    } else {
                                        let vfnames = self
                                            .names
                                            .enum_variant_fields(eid, v_idx)
                                            .unwrap_or(&[]);
                                        let (pat, init) = self.build_conv_field_parts(
                                            vfields,
                                            &ir_var.fields,
                                            vfnames,
                                            &format!("__ref_{v_idx}_"),
                                            FieldOwner::EnumVariant(eid, v_idx),
                                            dir,
                                            kelva_path,
                                            transport_prefix,
                                        );
                                        w.line_fmt(format_args!(
                                            "{rust_path}::{src_vname} {{ {pat} }} => Ok({dst_ename}::{dst_vname} {{ {init} }}),"
                                        ));
                                    }
                                }
                            });
                        },
                    );
                }
                _ => {}
            }
        }
        fn_ids
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_convert_arg_in(
        &self,
        expr: &str,
        ir_ty: IrType,
        spec: &ActionTypeSpec,
        in_fn_ids: &BTreeMap<String, usize>,
        kelva_path: &str,
        transport_prefix: &str,
        depth: usize,
    ) -> String {
        self.emit_convert_value(
            expr,
            ir_ty,
            spec,
            ConvDir::In { fn_ids: in_fn_ids },
            kelva_path,
            transport_prefix,
            depth,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_convert_ret_out(
        &self,
        expr: &str,
        ir_ty: IrType,
        spec: &ActionTypeSpec,
        out_fn_ids: &BTreeMap<String, usize>,
        kbp_expr: &str,
        kelva_path: &str,
        transport_prefix: &str,
        in_props_aggregate: bool,
        depth: usize,
    ) -> String {
        self.emit_convert_value(
            expr,
            ir_ty,
            spec,
            ConvDir::Out {
                fn_ids: out_fn_ids,
                kbp_expr,
                in_props_aggregate,
            },
            kelva_path,
            transport_prefix,
            depth,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_convert_value(
        &self,
        expr: &str,
        ir_ty: IrType,
        spec: &ActionTypeSpec,
        dir: ConvDir<'_>,
        kelva_path: &str,
        transport_prefix: &str,
        depth: usize,
    ) -> String {
        if spec_is_identity(spec) {
            return expr.to_owned();
        }
        let is_in = matches!(dir, ConvDir::In { .. });
        let tag = if is_in { "in" } else { "out" };
        let rtag = if is_in { "" } else { "r" };
        let recurse = |e: &str, ty: IrType, sp: &ActionTypeSpec| {
            self.emit_convert_value(e, ty, sp, dir, kelva_path, transport_prefix, depth + 1)
        };
        match spec {
            ActionTypeSpec::Identity => expr.to_owned(),
            ActionTypeSpec::BorrowStr | ActionTypeSpec::BorrowBytes => {
                if is_in {
                    format!("&({expr})")
                } else {
                    expr.to_owned()
                }
            }
            ActionTypeSpec::Borrow(inner) => {
                if is_in {
                    format!("&({})", recurse(expr, ir_ty, inner))
                } else {
                    expr.to_owned()
                }
            }
            ActionTypeSpec::IntNarrow(rust_ty) => {
                if is_in {
                    format!(
                        "{rust_ty}::try_from({expr}).map_err(|_| {kelva_path}::transport::RpcDispatchError::BadRequest(format!(\"value out of range for {rust_ty}\")))?"
                    )
                } else {
                    format!("i32::from({expr})")
                }
            }
            ActionTypeSpec::U32 => {
                if is_in {
                    format!(
                        "{{ let __n: f64 = {expr}; if !__n.is_finite() || __n.fract() != 0.0 || __n < 0.0 || __n > f64::from(u32::MAX) {{ return Err({kelva_path}::transport::RpcDispatchError::BadRequest(\"value out of range for u32\".to_owned())); }} __n as u32 }}"
                    )
                } else {
                    format!("f64::from({expr})")
                }
            }
            ActionTypeSpec::F32 => {
                if is_in {
                    format!(
                        "{{ let __n: f64 = {expr}; if __n.is_finite() && !(__n as f32).is_finite() {{ return Err({kelva_path}::transport::RpcDispatchError::BadRequest(\"value out of range for f32\".to_owned())); }} __n as f32 }}"
                    )
                } else {
                    format!("f64::from({expr})")
                }
            }
            ActionTypeSpec::U64 | ActionTypeSpec::Usize => {
                if !is_in {
                    return format!(
                        "i64::try_from(({expr}) as u64).map_err(|_| {kelva_path}::transport::RpcDispatchError::Internal(\"nested u64/usize return value exceeds i64::MAX\".to_owned()))?"
                    );
                }
                if matches!(spec, ActionTypeSpec::U64) {
                    format!("({expr}).cast_unsigned()")
                } else {
                    format!(
                        "usize::try_from(({expr}).cast_unsigned()).map_err(|_| {kelva_path}::transport::RpcDispatchError::BadRequest(\"value out of range for usize\".to_owned()))?"
                    )
                }
            }
            ActionTypeSpec::Isize => {
                if is_in {
                    format!(
                        "isize::try_from({expr}).map_err(|_| {kelva_path}::transport::RpcDispatchError::BadRequest(\"value out of range for isize\".to_owned()))?"
                    )
                } else {
                    format!("(({expr}) as i64)")
                }
            }
            ActionTypeSpec::SystemTime => {
                if is_in {
                    format!("{transport_prefix}__decode_rpc_system_time({expr})?")
                } else {
                    format!("{transport_prefix}__encode_rpc_system_time({expr})?")
                }
            }
            ActionTypeSpec::Handle => match dir {
                ConvDir::In { .. } => format!("({expr}).cast()"),
                ConvDir::Out {
                    kbp_expr,
                    in_props_aggregate: true,
                    ..
                } => format!(
                    "{{ let __h = {expr}; {kelva_path}::SealedHandle::from_slot(({kbp_expr}).push_handle(__h.mode(), __h.bytes())) }}"
                ),
                ConvDir::Out { .. } => format!("({expr}).cast::<()>()"),
            },
            ActionTypeSpec::Option(inner) => {
                let IrType::Option(inner_id) = ir_ty else {
                    return expr.to_owned();
                };
                let Some(inner_ty) = self.ir.resolve_type(inner_id) else {
                    return expr.to_owned();
                };
                let v = format!("__opt_{tag}_{depth}");
                let conv = recurse(&v, inner_ty, inner);
                format!("match {expr} {{ Some({v}) => Some({conv}), None => None }}")
            }
            ActionTypeSpec::Vec(inner) => {
                let IrType::List(elem_id) = ir_ty else {
                    return expr.to_owned();
                };
                let Some(elem_ty) = self.ir.resolve_type(elem_id) else {
                    return expr.to_owned();
                };
                let (src, out, v) = (
                    format!("__vec_{rtag}src_{depth}"),
                    format!("__vec_{rtag}out_{depth}"),
                    format!("__vec_{rtag}it_{depth}"),
                );
                let conv = recurse(&v, elem_ty, inner);
                format!(
                    "{{ let {src} = {expr}; let mut {out} = Vec::with_capacity({src}.len()); for {v} in {src} {{ {out}.push({conv}); }} {out} }}"
                )
            }
            ActionTypeSpec::BTreeSet(inner) | ActionTypeSpec::HashSet(inner) => {
                let IrType::Set(elem_id) = ir_ty else {
                    return expr.to_owned();
                };
                let Some(elem_ty) = self.ir.resolve_type(elem_id) else {
                    return expr.to_owned();
                };
                let init = if is_in && matches!(spec, ActionTypeSpec::HashSet(_)) {
                    "std::collections::HashSet::new()"
                } else {
                    "std::collections::BTreeSet::new()"
                };
                let (out, v) = (
                    format!("__set_{rtag}out_{depth}"),
                    format!("__set_{rtag}it_{depth}"),
                );
                let conv = recurse(&v, elem_ty, inner);
                format!(
                    "{{ let mut {out} = {init}; for {v} in {expr} {{ {out}.insert({conv}); }} {out} }}"
                )
            }
            ActionTypeSpec::BTreeMap(k_spec, v_spec) | ActionTypeSpec::HashMap(k_spec, v_spec) => {
                let IrType::Map(k_id, v_id) = ir_ty else {
                    return expr.to_owned();
                };
                let (Some(k_ty), Some(v_ty)) =
                    (self.ir.resolve_type(k_id), self.ir.resolve_type(v_id))
                else {
                    return expr.to_owned();
                };
                let init = if is_in && matches!(spec, ActionTypeSpec::HashMap(_, _)) {
                    "std::collections::HashMap::new()"
                } else {
                    "std::collections::BTreeMap::new()"
                };
                let (out, kv, vv) = (
                    format!("__map_{rtag}out_{depth}"),
                    format!("__m{rtag}k_{depth}"),
                    format!("__m{rtag}v_{depth}"),
                );
                let ck = recurse(&kv, k_ty, k_spec);
                let cv = recurse(&vv, v_ty, v_spec);
                format!(
                    "{{ let mut {out} = {init}; for ({kv}, {vv}) in {expr} {{ {out}.insert({ck}, {cv}); }} {out} }}"
                )
            }
            ActionTypeSpec::Tuple(elem_specs) => {
                let IrType::Tuple(sid) = ir_ty else {
                    return expr.to_owned();
                };
                let Some(schema) = self.ir.resolve_tuple(sid) else {
                    return expr.to_owned();
                };
                if schema.elements.is_empty() {
                    return format!("{{ let _ = {expr}; () }}");
                }
                let mut pats = Vec::with_capacity(schema.elements.len());
                let mut convs = Vec::with_capacity(schema.elements.len());
                for (i, &eid) in schema.elements.iter().enumerate() {
                    let tvar = format!("__{rtag}t_{depth}_{i}");
                    let conv = match (self.ir.resolve_type(eid), elem_specs.get(i)) {
                        (Some(ety), Some(espec)) => recurse(&tvar, ety, espec),
                        _ => tvar.clone(),
                    };
                    pats.push(tvar);
                    convs.push(conv);
                }
                if pats.len() == 1 {
                    format!("{{ let ({},) = {expr}; ({},) }}", pats[0], convs[0])
                } else {
                    format!(
                        "{{ let ({}) = {expr}; ({}) }}",
                        pats.join(", "),
                        convs.join(", ")
                    )
                }
            }
            ActionTypeSpec::LocalType(key) => match dir {
                ConvDir::In { fn_ids } => fn_ids
                    .get(key)
                    .map_or_else(|| expr.to_owned(), |id| format!("__conv_in_{id}({expr})?")),
                ConvDir::Out {
                    fn_ids, kbp_expr, ..
                } => fn_ids.get(key).map_or_else(
                    || expr.to_owned(),
                    |id| format!("__conv_out_{id}({expr}, {kbp_expr})?"),
                ),
            },
        }
    }

    fn is_form_decodable_type(&self, ty: IrType) -> bool {
        match ty {
            IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::F64
            | IrType::Timestamp
            | IrType::Utf8Str => true,
            IrType::Option(id) | IrType::List(id) => {
                self.ir.resolve_type(id).is_some_and(is_form_primitive_type)
            }
            IrType::Struct(sid) => {
                !self.rpc_in_struct_names.contains_key(&sid)
                    && self.structs_by_id.get(&sid).is_some_and(|s| {
                        s.fields.iter().all(|f| match f.ty {
                            t if is_form_primitive_type(t) => true,
                            IrType::Option(id) | IrType::List(id) => {
                                self.ir.resolve_type(id).is_some_and(is_form_primitive_type)
                            }
                            _ => false,
                        })
                    })
            }
            _ => false,
        }
    }

    fn emit_form_param_decode(
        &self,
        key: &str,
        prefix: Option<&str>,
        ty: IrType,
        spec: Option<&ActionTypeSpec>,
        local_types: Option<&BTreeMap<String, ActionLocalTypeDef>>,
    ) -> String {
        let keys = candidate_form_keys(key, prefix);
        let keys_lit = format!(
            "&[{}]",
            keys.iter()
                .map(|k| format!("{k:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let is_unsigned_64 = matches!(
            unwrap_borrow_spec(spec),
            Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize)
        );
        match ty {
            IrType::Utf8Str => {
                format!("__form_find_str(__form_pairs, {keys_lit}).unwrap_or(\"\").to_owned()")
            }
            IrType::Bool => {
                format!("__form_parse_bool(__form_find_str(__form_pairs, {keys_lit}))")
            }
            IrType::I32 => {
                format!("__form_parse_i32(__form_find_str(__form_pairs, {keys_lit}))?")
            }
            IrType::I64 => {
                if is_unsigned_64 {
                    format!(
                        "__form_parse_u64(__form_find_str(__form_pairs, {keys_lit}))?.cast_signed()"
                    )
                } else {
                    format!("__form_parse_i64(__form_find_str(__form_pairs, {keys_lit}))?")
                }
            }
            IrType::F64 => {
                format!("__form_parse_f64(__form_find_str(__form_pairs, {keys_lit}))?")
            }
            IrType::Timestamp => {
                format!("__form_parse_i64(__form_find_str(__form_pairs, {keys_lit}))?")
            }
            IrType::Option(inner_id) => {
                let Some(inner_ty) = self.ir.resolve_type(inner_id) else {
                    return "None".to_owned();
                };
                let inner_spec = match unwrap_borrow_spec(spec) {
                    Some(ActionTypeSpec::Option(s)) => Some(s.as_ref()),
                    _ => None,
                };
                let inner_u64 = matches!(
                    inner_spec,
                    Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize)
                );
                let parse_some = emit_form_parse_scalar_some("__v", inner_ty, inner_u64);
                format!(
                    "match __form_find_str(__form_pairs, {keys_lit}) {{ None | Some(\"\") => None, Some(__v) => Some({parse_some}) }}"
                )
            }
            IrType::List(elem_id) => {
                let Some(elem_ty) = self.ir.resolve_type(elem_id) else {
                    return "Vec::new()".to_owned();
                };
                let elem_spec = match unwrap_borrow_spec(spec) {
                    Some(ActionTypeSpec::Vec(s)) => Some(s.as_ref()),
                    _ => None,
                };
                let elem_u64 =
                    matches!(elem_spec, Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize));
                let parse_item = emit_form_parse_scalar_some("__v", elem_ty, elem_u64);
                format!(
                    "{{ let mut __items = Vec::new(); for __ck in {keys_lit} {{ for (__k, __v) in __form_pairs {{ if __k == *__ck {{ let __v = __v.as_str(); __items.push({parse_item}); }} }} if !__items.is_empty() {{ break; }} }} __items }}"
                )
            }
            IrType::Struct(sid) => {
                let Some(schema) = self.structs_by_id.get(&sid) else {
                    return "()".to_owned();
                };
                let sname = format!("{}::{}", self.props_module, self.names.struct_names[&sid]);
                let fnames = &self.names.struct_fields[&sid];
                let field_specs = match unwrap_borrow_spec(spec) {
                    Some(ActionTypeSpec::LocalType(key)) => local_types
                        .and_then(|lt| lt.get(key))
                        .and_then(|def| match def {
                            ActionLocalTypeDef::Struct { fields, .. } => Some(fields.as_slice()),
                            ActionLocalTypeDef::Enum { .. } => None,
                        }),
                    _ => None,
                };
                let mut field_inits = Vec::with_capacity(schema.fields.len());
                for (idx, field) in schema.fields.iter().enumerate() {
                    let fname = &fnames[idx];
                    let fspec = field_specs.and_then(|fs| fs.get(idx)).map(|(_, s)| s);
                    let fdec = self.emit_form_param_decode(
                        &field.name,
                        Some(key),
                        field.ty,
                        fspec,
                        local_types,
                    );
                    field_inits.push(format!("{fname}: {fdec}"));
                }
                format!("{sname} {{ {} }}", field_inits.join(", "))
            }
            _ => "()".to_owned(),
        }
    }

    pub(crate) fn emit_rpc_schema_decoders(&self, w: &mut CodeWriter, rpc_plans: &[RpcPlan<'_>]) {
        let mut needed_structs = HashSet::new();
        let mut needed_enums = HashSet::new();
        let mut needed_unions = HashSet::new();
        let mut struct_field_specs: HashMap<u16, Vec<ActionTypeSpec>> = HashMap::new();
        let mut enum_variant_field_specs: HashMap<(u16, usize), Vec<ActionTypeSpec>> =
            HashMap::new();
        for plan in rpc_plans {
            for (_, pty) in &plan.rpc.params {
                collect_referenced_schemas(
                    self.ir,
                    &self.structs_by_id,
                    &self.enums_by_id,
                    *pty,
                    &mut needed_structs,
                    &mut needed_enums,
                    &mut needed_unions,
                );
            }
            if let Some(meta) = &plan.action_meta {
                let mut local_ir = BTreeMap::new();
                for ((_, pty), pspec) in plan.rpc.params.iter().zip(meta.param_specs.iter()) {
                    self.collect_local_type_ir_map(*pty, pspec, &meta.local_types, &mut local_ir);
                }
                for (key, ir_ty) in local_ir {
                    let Some(def) = meta.local_types.get(&key) else {
                        continue;
                    };
                    match (def, ir_ty) {
                        (ActionLocalTypeDef::Struct { fields, .. }, IrType::Struct(sid)) => {
                            struct_field_specs
                                .entry(sid)
                                .or_insert_with(|| fields.iter().map(|(_, s)| s.clone()).collect());
                        }
                        (ActionLocalTypeDef::Enum { variants, .. }, IrType::TaggedEnum(eid)) => {
                            for (v_idx, (_, vfields)) in variants.iter().enumerate() {
                                enum_variant_field_specs
                                    .entry((eid, v_idx))
                                    .or_insert_with(|| {
                                        vfields.iter().map(|(_, s)| s.clone()).collect()
                                    });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        w.line("const MAX_RPC_DECODE_DEPTH: usize = 64;");
        w.line("const MAX_RPC_DECODE_BUDGET: usize = 65_536;");
        w.blank();

        for s in &self.ir.structs {
            if !needed_structs.contains(&s.schema_id) {
                continue;
            }
            let snake = &self.names.struct_snake[&s.schema_id];
            let out_ty = self.rpc_input_type(IrType::Struct(s.schema_id));
            let handle_as_slot = !self.rpc_in_struct_names.contains_key(&s.schema_id);
            let fnames = &self.names.struct_fields[&s.schema_id];

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, base_off: usize, depth: usize, budget: &mut usize) -> Result<{out_ty}, kelva::transport::RpcDispatchError>"
                ),
                |w| {
                    emit_rpc_depth_and_budget_guard(w);
                    if s.fields.is_empty() {
                        w.line("let _ = (rpc, base_off);");
                        w.line_fmt(format_args!("Ok({out_ty} {{}})"));
                        return;
                    }
                    if s.byte_size > 0 {
                        w.block(
                            "if base_off < rpc.value_buf_start() || !base_off.is_multiple_of(8)",
                            |w| {
                                w.line(
                                    "return Err(kelva::transport::RpcDispatchError::BadRequest(\"invalid struct offset\".to_owned()));",
                                );
                            },
                        );
                        w.line_fmt(format_args!(
                            "let _ = rpc.read_slice(base_off, {})?;",
                            s.byte_size
                        ));
                    } else {
                        w.line("let _ = (rpc, base_off);");
                    }
                    w.block_suffix(&format!("Ok({out_ty}"), ")", |w| {
                        self.emit_rpc_decode_fields(
                            w,
                            &s.fields,
                            fnames,
                            struct_field_specs.get(&s.schema_id).map(Vec::as_slice),
                            FieldOwner::Struct(s.schema_id),
                            handle_as_slot,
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
            let out_ty = self.rpc_input_type(IrType::TaggedEnum(e.schema_id));
            let handle_as_slot = !self.rpc_in_enum_names.contains_key(&e.schema_id);
            let vnames = &self.names.enum_variants[&e.schema_id];

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, slot: kelva::kbp::TaggedSlot, depth: usize, budget: &mut usize) -> Result<{out_ty}, kelva::transport::RpcDispatchError>"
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
                                w.line_fmt(format_args!("{v_idx} => Ok({out_ty}::{vname}),"));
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
                                        &format!("Ok({out_ty}::{vname}"),
                                        ")",
                                        |w| {
                                            self.emit_rpc_decode_fields(
                                                w,
                                                &variant.fields,
                                                vfnames,
                                                enum_variant_field_specs
                                                    .get(&(e.schema_id, v_idx))
                                                    .map(Vec::as_slice),
                                                FieldOwner::EnumVariant(e.schema_id, v_idx),
                                                handle_as_slot,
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
            let out_ty = self.rpc_input_type(IrType::Union(u.schema_id));
            let handle_as_slot = !self.rpc_in_union_names.contains_key(&u.schema_id);
            let vnames = &self.names.union_variants[&u.schema_id];
            let has_i32 = u
                .variants
                .iter()
                .any(|&tid| self.ir.resolve_type(tid) == Some(IrType::I32));

            w.block(
                &format!(
                    "fn decode_{snake}_rpc(rpc: &kelva::kbp::RpcRequest<'_>, slot: kelva::kbp::TaggedSlot, depth: usize, budget: &mut usize) -> Result<{out_ty}, kelva::transport::RpcDispatchError>"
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
                        let raw_dec = self.emit_rpc_decode_slot_with_spec(
                            "slot",
                            vty,
                            None,
                            "depth - 1",
                            "budget",
                            handle_as_slot,
                        );
                        let dec = if boxed {
                            format!("Box::new({raw_dec})")
                        } else {
                            raw_dec
                        };
                        if let Some((tag_name, meta_sid)) = union_variant_tag(vty) {
                            if let Some(sid) = meta_sid {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::{tag_name}) && slot.meta == {sid} {{ return Ok({out_ty}::{vname}({dec})); }}"
                                ));
                            } else {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::{tag_name}) {{ return Ok({out_ty}::{vname}({dec})); }}"
                                ));
                            }
                            if vty == IrType::F64 && !has_i32 {
                                w.line_fmt(format_args!(
                                    "if __tag == Some(kelva::kbp::Tag::Int32OrUInt32) {{ return Ok({out_ty}::{vname}(f64::from(rpc.read_i32(slot)?))); }}"
                                ));
                            }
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
        field_specs: Option<&[ActionTypeSpec]>,
        owner: FieldOwner,
        handle_as_slot: bool,
    ) {
        for (idx, field) in fields.iter().enumerate() {
            let fname = &fnames[idx];
            let fspec = field_specs.and_then(|specs| specs.get(idx));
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
            let dec = self.emit_rpc_decode_static_field(
                &pos_expr,
                field.ty,
                fspec,
                boxed,
                handle_as_slot,
            );
            w.line_fmt(format_args!("{fname}: {dec},"));
        }
    }

    fn emit_rpc_decode_static_field(
        &self,
        pos_expr: &str,
        ty: IrType,
        spec: Option<&ActionTypeSpec>,
        boxed: bool,
        handle_as_slot: bool,
    ) -> String {
        match ty {
            IrType::Unit => "()".to_owned(),
            IrType::Bool => format!("(rpc.read_arena_u8({pos_expr})? != 0)"),
            IrType::I32 => format!("rpc.read_arena_i32({pos_expr})?"),
            IrType::I64 => {
                if matches!(
                    unwrap_borrow_spec(spec),
                    Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize)
                ) {
                    format!(
                        "{{ let __v = rpc.read_arena_i64({pos_expr})?; if __v < 0 {{ return Err(kelva::transport::RpcDispatchError::BadRequest(\"negative value out of range for u64\".to_owned())); }} __v }}"
                    )
                } else {
                    format!("rpc.read_arena_i64({pos_expr})?")
                }
            }
            IrType::Timestamp => format!("rpc.read_arena_i64({pos_expr})?"),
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
                if handle_as_slot {
                    format!(
                        "{{ let __fslot = rpc.read_slot_at({pos_expr})?; let _ = rpc.read_server_handle(__fslot)?; kelva::SealedHandle::from_slot(__fslot) }}"
                    )
                } else {
                    format!(
                        "{{ let __fslot = rpc.read_slot_at({pos_expr})?; let (__mode, __bytes) = rpc.read_server_handle(__fslot)?; kelva::transport::consume_rpc_budget(budget, __bytes.len() / 64 + 1)?; kelva::kbp::ServerHandle::<()>::new(__mode, __bytes.to_vec()) }}"
                    )
                }
            }
            IrType::Option(_) if boxed => {
                let inner = self.emit_rpc_decode_slot_with_spec(
                    "__fslot",
                    ty,
                    spec,
                    "depth - 1",
                    "budget",
                    handle_as_slot,
                );
                format!(
                    "{{ let __fslot = rpc.read_slot_at({pos_expr})?; ({inner}).map(Box::new) }}"
                )
            }
            other => {
                let inner = self.emit_rpc_decode_slot_with_spec(
                    "__fslot",
                    other,
                    spec,
                    "depth - 1",
                    "budget",
                    handle_as_slot,
                );
                if boxed {
                    format!("{{ let __fslot = rpc.read_slot_at({pos_expr})?; Box::new({inner}) }}")
                } else {
                    format!("{{ let __fslot = rpc.read_slot_at({pos_expr})?; {inner} }}")
                }
            }
        }
    }

    fn emit_rpc_decode_slot_with_spec(
        &self,
        slot_expr: &str,
        ty: IrType,
        spec: Option<&ActionTypeSpec>,
        depth_expr: &str,
        budget_expr: &str,
        handle_as_slot: bool,
    ) -> String {
        let spec = unwrap_borrow_spec(spec);
        let dec = |sl: &str, t: IrType, sp: Option<&ActionTypeSpec>, d: &str| {
            self.emit_rpc_decode_slot_with_spec(sl, t, sp, d, budget_expr, handle_as_slot)
        };
        match ty {
            IrType::Unit => format!(
                "{{ if !kelva::kbp::RpcRequest::is_null({slot_expr}) && !kelva::kbp::RpcRequest::is_undefined({slot_expr}) {{ return Err(kelva::kbp::RpcError::TagMismatch {{ expected: kelva::kbp::Tag::NullOrUndefined, actual: ({slot_expr}).tag }}.into()); }} () }}"
            ),
            IrType::Bool => format!("rpc.read_bool({slot_expr})?"),
            IrType::I32 => format!("rpc.read_i32({slot_expr})?"),
            IrType::I64 => {
                if matches!(spec, Some(ActionTypeSpec::U64 | ActionTypeSpec::Usize)) {
                    format!("__read_rpc_u64(rpc, {slot_expr})?.cast_signed()")
                } else {
                    format!("rpc.read_i64({slot_expr})?")
                }
            }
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
                    let inner_spec = match spec {
                        Some(ActionTypeSpec::Option(s)) => Some(s.as_ref()),
                        _ => None,
                    };
                    let inner_dec = dec(slot_expr, inner_ty, inner_spec, depth_expr);
                    format!(
                        "if kelva::kbp::RpcRequest::is_null({slot_expr}) || kelva::kbp::RpcRequest::is_undefined({slot_expr}) {{ None }} else {{ Some({inner_dec}) }}"
                    )
                } else {
                    "None".to_owned()
                }
            }
            IrType::List(elem_id) => {
                if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                    let elem_spec = match spec {
                        Some(ActionTypeSpec::Vec(s)) => Some(s.as_ref()),
                        _ => None,
                    };
                    let elem_dec = dec("__item_slot", elem_ty, elem_spec, "__next_depth");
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
                    let (k_spec, v_spec) = match spec {
                        Some(
                            ActionTypeSpec::BTreeMap(ks, vs) | ActionTypeSpec::HashMap(ks, vs),
                        ) => (Some(ks.as_ref()), Some(vs.as_ref())),
                        _ => (None, None),
                    };
                    let k_dec = dec("__k_slot", k_ty, k_spec, "__next_depth");
                    let v_dec = dec("__v_slot", v_ty, v_spec, "__next_depth");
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
                    let elem_spec = match spec {
                        Some(ActionTypeSpec::BTreeSet(s) | ActionTypeSpec::HashSet(s)) => {
                            Some(s.as_ref())
                        }
                        _ => None,
                    };
                    let elem_dec = dec("__item_slot", elem_ty, elem_spec, "__next_depth");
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
                let elem_specs = match spec {
                    Some(ActionTypeSpec::Tuple(list)) => Some(list.as_slice()),
                    _ => None,
                };
                let mut stmts = String::new();
                let mut vars = Vec::with_capacity(len);
                for (idx, &elem_id) in schema.elements.iter().enumerate() {
                    let espec = elem_specs.and_then(|s| s.get(idx));
                    let elem_dec = self.ir.resolve_type(elem_id).map_or_else(
                        || "()".to_owned(),
                        |elem_ty| {
                            self.emit_rpc_decode_slot_with_spec(
                                &format!("__tup_slot_{idx}"),
                                elem_ty,
                                espec,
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

fn unwrap_borrow_spec(mut spec: Option<&ActionTypeSpec>) -> Option<&ActionTypeSpec> {
    while let Some(ActionTypeSpec::Borrow(inner)) = spec {
        spec = Some(inner.as_ref());
    }
    spec
}

fn spec_is_identity(spec: &ActionTypeSpec) -> bool {
    match spec {
        ActionTypeSpec::Identity => true,
        ActionTypeSpec::Option(inner)
        | ActionTypeSpec::Vec(inner)
        | ActionTypeSpec::BTreeSet(inner) => spec_is_identity(inner),
        ActionTypeSpec::BTreeMap(k, v) => spec_is_identity(k) && spec_is_identity(v),
        ActionTypeSpec::Tuple(elems) => elems.iter().all(spec_is_identity),
        _ => false,
    }
}

fn is_form_primitive_type(ty: IrType) -> bool {
    matches!(
        ty,
        IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::F64
            | IrType::Timestamp
            | IrType::Utf8Str
    )
}

fn emit_form_parse_scalar_some(var: &str, ty: IrType, is_u64: bool) -> String {
    match ty {
        IrType::Utf8Str => format!("{var}.to_owned()"),
        IrType::Bool => format!("__form_parse_bool(Some({var}))"),
        IrType::I32 => format!("__form_parse_i32(Some({var}))?"),
        IrType::I64 => {
            if is_u64 {
                format!("__form_parse_u64(Some({var}))?.cast_signed()")
            } else {
                format!("__form_parse_i64(Some({var}))?")
            }
        }
        IrType::F64 => format!("__form_parse_f64(Some({var}))?"),
        IrType::Timestamp => format!("__form_parse_i64(Some({var}))?"),
        _ => "()".to_owned(),
    }
}

#[derive(Clone, Copy)]
enum ConvDir<'a> {
    In {
        fn_ids: &'a BTreeMap<String, usize>,
    },
    Out {
        fn_ids: &'a BTreeMap<String, usize>,
        kbp_expr: &'a str,
        in_props_aggregate: bool,
    },
}

fn unbox_conv_expr(fvar: &str, ty: IrType, boxed: bool) -> String {
    if !boxed {
        return fvar.to_owned();
    }
    if matches!(ty, IrType::Option(_)) {
        format!("{fvar}.map(|__b| *__b)")
    } else {
        format!("(*{fvar})")
    }
}

fn box_conv_expr(expr: String, ty: IrType, boxed: bool) -> String {
    if !boxed {
        return expr;
    }
    if matches!(ty, IrType::Option(_)) {
        format!("({expr}).map(Box::new)")
    } else {
        format!("Box::new({expr})")
    }
}

const fn union_variant_tag(vty: IrType) -> Option<(&'static str, Option<u16>)> {
    match vty {
        IrType::Unit => Some(("NullOrUndefined", None)),
        IrType::Bool => Some(("Bool", None)),
        IrType::I32 => Some(("Int32OrUInt32", None)),
        IrType::F64 => Some(("Float64", None)),
        IrType::I64 => Some(("Int64OrBigInt", None)),
        IrType::Timestamp => Some(("Timestamp", None)),
        IrType::Utf8Str | IrType::TrustedHtml => Some(("Utf8Str", None)),
        IrType::Bytes => Some(("Bytes", None)),
        IrType::List(_) | IrType::Tuple(_) => Some(("Array", None)),
        IrType::Map(_, _) => Some(("Map", None)),
        IrType::Set(_) => Some(("Set", None)),
        IrType::Struct(sid) => Some(("Struct", Some(sid))),
        IrType::TaggedEnum(sid) => Some(("TaggedEnum", Some(sid))),
        IrType::ServerHandle { .. } => Some(("ServerHandle", None)),
        IrType::Option(_) | IrType::Union(_) => None,
    }
}

fn emit_rpc_runtime_helpers(w: &mut CodeWriter) {
    w.lines(
        r#"#[doc(hidden)]
pub fn __read_rpc_u64(rpc: &kelva::kbp::RpcRequest<'_>, slot: kelva::kbp::TaggedSlot) -> Result<u64, kelva::transport::RpcDispatchError> {
    if slot.tag != kelva::kbp::Tag::Int64OrBigInt.as_u8() {
        return Err(kelva::kbp::RpcError::TagMismatch { expected: kelva::kbp::Tag::Int64OrBigInt, actual: slot.tag }.into());
    }
    match slot.subtype {
        0 => {
            if slot.meta != 1 {
                return Err(kelva::kbp::RpcError::InvalidLimbCount { expected: 1, actual: slot.meta }.into());
            }
            let signed = rpc.read_arena_i64(slot.payload as usize)?;
            u64::try_from(signed).map_err(|_| kelva::transport::RpcDispatchError::BadRequest("negative value out of range for u64".to_owned()))
        }
        1 => {
            if slot.meta == 0 { return Ok(0); }
            if slot.meta != 1 {
                return Err(kelva::transport::RpcDispatchError::BadRequest("value exceeds u64::MAX".to_owned()));
            }
            Ok(rpc.read_arena_i64(slot.payload as usize)?.cast_unsigned())
        }
        _ => Err(kelva::transport::RpcDispatchError::BadRequest("negative value out of range for u64".to_owned())),
    }
}

#[doc(hidden)]
pub fn __encode_rpc_u64(kbp: &mut kelva::kbp::KbpBuilder, val: u64) -> kelva::kbp::TaggedSlot {
    if let Ok(signed) = i64::try_from(val) {
        kbp.encode_i64(signed)
    } else {
        let off = kbp.reserve_struct(8);
        kbp.write_arena_i64(off, val.cast_signed());
        kelva::kbp::TaggedSlot::new(kelva::kbp::Tag::Int64OrBigInt, 1, 1, off)
    }
}

#[doc(hidden)]
pub fn __decode_rpc_system_time(ms: i64) -> Result<std::time::SystemTime, kelva::transport::RpcDispatchError> {
    let dur = std::time::Duration::from_millis(ms.unsigned_abs());
    let res = if ms >= 0 { std::time::UNIX_EPOCH.checked_add(dur) } else { std::time::UNIX_EPOCH.checked_sub(dur) };
    res.ok_or_else(|| kelva::transport::RpcDispatchError::BadRequest("timestamp out of SystemTime range".to_owned()))
}

#[doc(hidden)]
pub fn __encode_rpc_system_time(ts: std::time::SystemTime) -> Result<i64, kelva::transport::RpcDispatchError> {
    match ts.duration_since(std::time::UNIX_EPOCH) {
        Ok(dur) => i64::try_from(dur.as_millis()).map_err(|_| kelva::transport::RpcDispatchError::Internal("SystemTime exceeds i64 milliseconds".to_owned())),
        Err(err) => {
            let ms = i64::try_from(err.duration().as_millis()).map_err(|_| kelva::transport::RpcDispatchError::Internal("SystemTime exceeds i64 milliseconds".to_owned()))?;
            ms.checked_neg().ok_or_else(|| kelva::transport::RpcDispatchError::Internal("SystemTime underflows i64 milliseconds".to_owned()))
        }
    }
}

fn __form_find_str<'a>(pairs: &'a [(String, String)], keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| pairs.iter().find_map(|(k, v)| (k == key).then_some(v.as_str())))
}

fn __form_parse_bool(val: Option<&str>) -> bool {
    val.is_some_and(|s| !matches!(s.trim(), "" | "false" | "0" | "off"))
}
"#,
    );
    for (ty, zero) in [("i32", "0"), ("i64", "0"), ("u64", "0"), ("f64", "0.0")] {
        w.block(
            &format!("fn __form_parse_{ty}(val: Option<&str>) -> Result<{ty}, kelva::transport::RpcDispatchError>"),
            |w| {
                w.line("let raw = val.map(str::trim).unwrap_or(\"\");");
                w.line_fmt(format_args!("if raw.is_empty() {{ return Ok({zero}); }}"));
                w.line_fmt(format_args!(
                    "raw.parse::<{ty}>().map_err(|_| kelva::transport::RpcDispatchError::BadRequest(\"invalid {ty} form field\".to_owned()))"
                ));
            },
        );
        w.blank();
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

fn to_camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut cap_next = false;
    for ch in name.chars() {
        if ch == '_' || ch == '-' {
            cap_next = !out.is_empty();
        } else if cap_next {
            out.push(ch.to_ascii_uppercase());
            cap_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn camel_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn candidate_form_keys(name: &str, prefix: Option<&str>) -> Vec<String> {
    let mut keys = Vec::new();
    let camel = to_camel_case(name);
    let snake = camel_to_snake(&camel);
    if let Some(p) = prefix {
        let p_camel = to_camel_case(p);
        for candidate in [
            format!("{p}.{name}"),
            format!("{p_camel}.{camel}"),
            format!("{p}.{snake}"),
        ] {
            if !keys.contains(&candidate) {
                keys.push(candidate);
            }
        }
    }
    for candidate in [name.to_owned(), camel, snake] {
        if !keys.contains(&candidate) {
            keys.push(candidate);
        }
    }
    keys
}
