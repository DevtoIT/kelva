use std::fmt::Write as _;

use kelvac_ir::{IrFlushPolicy, IrStaticHead, IrType, wire};
use kelvac_rs_common::CodeWriter;

use crate::emit::HyperTransportEmitter;
use crate::plan::{AsyncTaskPlan, ModulePlans, RoutePlan, RpcPlan};

impl HyperTransportEmitter<'_> {
    pub(crate) fn emit_route_param_structs(w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        for plan in plans
            .regular_routes
            .iter()
            .chain(plans.not_found_routes.iter())
        {
            if let Some(params) = &plan.params {
                w.line("#[derive(Debug, Clone, PartialEq, Eq)]");
                w.block(&format!("pub struct {}", params.struct_name), |w| {
                    for (field_ident, _) in &params.fields {
                        w.line_fmt(format_args!("pub {field_ident}: String,"));
                    }
                });
                w.blank();
            }
        }
    }

    pub(crate) fn emit_handlers_trait(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        w.block("pub trait Routes: Send + Sync + 'static", |w| {
            for plan in plans
                .regular_routes
                .iter()
                .chain(plans.not_found_routes.iter())
            {
                let output_ty = if plan.dynamic_head {
                    format!("kelva::RouteOutput<{}>", plan.props_ty)
                } else {
                    plan.props_ty.clone()
                };
                w.line_fmt(format_args!("fn {}(", plan.method_name));
                w.indent();
                w.line("&self,");
                w.line("ctx: &mut kelva::PageContext<'_>,");
                if let Some(params) = &plan.params {
                    w.line_fmt(format_args!("params: {},", params.struct_name));
                }
                w.dedent();

                if !plan.dynamic_head
                    && let Some(empty_expr) = &plan.empty_props_expr
                {
                    let ret_sig = format!(
                        ") -> impl std::future::Future<Output = kelva::Result<{output_ty}>> + Send"
                    );
                    w.block(&ret_sig, |w| {
                        if plan.params.is_some() {
                            w.line("let _ = (ctx, params);");
                        } else {
                            w.line("let _ = ctx;");
                        }
                        w.line_fmt(format_args!("async {{ Ok({empty_expr}) }}"));
                    });
                } else {
                    w.line_fmt(format_args!(
                        ") -> impl std::future::Future<Output = kelva::Result<{output_ty}>> + Send;"
                    ));
                }
            }

            for layout in &plans.layout_loaders {
                w.line_fmt(format_args!("fn {}(", layout.method_name));
                w.indent();
                w.line("&self,");
                w.line("ctx: &mut kelva::PageContext<'_>,");
                w.dedent();
                w.line_fmt(format_args!(
                    ") -> impl std::future::Future<Output = kelva::Result<{}>> + Send;",
                    layout.props_ty
                ));
            }

            for task in &plans.async_tasks {
                w.line_fmt(format_args!("fn {}(", task.method_name));
                w.indent();
                w.line("&self,");
                w.line("ctx: &mut kelva::PageContext<'_>,");
                w.dedent();
                w.line_fmt(format_args!(
                    ") -> impl std::future::Future<Output = kelva::Result<{}>> + Send;",
                    task.props_ty
                ));
            }

            for plan in &plans.rpc_plans {
                if plan.action_meta.is_some() {
                    continue;
                }
                w.line_fmt(format_args!("fn {}(", plan.method_name));
                w.indent();
                w.line("&self,");
                for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                    let rust_ty = self.rpc_type(*pty);
                    w.line_fmt(format_args!("{pname}: {rust_ty},"));
                }
                w.line("actor_hash: [u8; 32],");
                w.dedent();
                let ret_ty = self.rpc_type(plan.rpc.ret_ty);
                w.line_fmt(format_args!(
                    ") -> impl std::future::Future<Output = Result<{ret_ty}, kelva::transport::RpcDispatchError>> + Send;"
                ));
            }
        });
        w.blank();
    }

    pub(crate) fn emit_actions_trait(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        if !plans.has_method_actions {
            return;
        }
        w.line("#[doc(hidden)]");
        w.block("pub trait __KelvaActions: Routes", |w| {
            for plan in &plans.rpc_plans {
                let (Some(action_idx), Some(meta)) = (plan.action_idx, &plan.action_meta) else {
                    continue;
                };
                if meta.is_async {
                    w.line_fmt(format_args!("fn __action_{action_idx}<'a>("));
                    w.indent();
                    w.line("&'a self,");
                    for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                        let rust_ty = self.rpc_type(*pty);
                        w.line_fmt(format_args!("{pname}: {rust_ty},"));
                    }
                    w.line("__req_ctx: &'a mut kelva::RequestContext,");
                    w.dedent();
                    w.line(
                        ") -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError>> + Send + 'a>>;",
                    );
                } else {
                    w.line_fmt(format_args!("fn __action_{action_idx}("));
                    w.indent();
                    w.line("&self,");
                    for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                        let rust_ty = self.rpc_type(*pty);
                        w.line_fmt(format_args!("{pname}: {rust_ty},"));
                    }
                    w.line("__req_ctx: &mut kelva::RequestContext,");
                    w.dedent();
                    w.line(
                        ") -> Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError>;",
                    );
                }
            }
        });
        w.blank();
    }

    pub(crate) fn emit_router_dispatch(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        let app_bound = if plans.has_method_actions {
            "__KelvaActions"
        } else {
            "Routes"
        };

        w.line_fmt(format_args!(
            "pub async fn router_dispatch<App: {app_bound}>("
        ));
        w.indent();
        w.line("req: kelva::http::Request<kelva_hyper::Incoming>,");
        w.line("handlers: std::sync::Arc<App>,");
        w.line("handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,");
        w.dedent();
        w.block(
            ") -> kelva::http::Response<kelva::transport::SsrStreamBody>",
            |w| {
                w.line(
                    "router_dispatch_with_assets(req, handlers, handle_codec, default_asset_config()).await",
                );
            },
        );
        w.blank();

        w.line("#[allow(unexpected_cfgs)]");
        w.line_fmt(format_args!(
            "pub async fn router_dispatch_with_assets<App: {app_bound}>("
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
                w.block(
                    &format!(
                        "if req.method() == kelva::http::Method::POST && req.uri().path() == {:?}",
                        wire::RPC_PATH
                    ),
                    |w| {
                        if plans.rpc_plans.is_empty() {
                            w.line(
                                "return kelva::transport::status_response(kelva::http::StatusCode::NOT_FOUND);",
                            );
                        } else {
                            w.line("return dispatch_kelva_rpc(req, handlers, handle_codec).await;");
                        }
                    },
                );
                w.blank();

                w.block(
                    "if req.method() != kelva::http::Method::GET && req.method() != kelva::http::Method::HEAD",
                    |w| {
                        w.line("return kelva::transport::status_text_response(");
                        w.indent();
                        w.line("kelva::http::StatusCode::METHOD_NOT_ALLOWED,");
                        w.line("\"Method Not Allowed\",");
                        w.dedent();
                        w.line(");");
                    },
                );
                w.blank();

                w.line("let (parts, _body) = req.into_parts();");
                w.line("let is_head = parts.method == kelva::http::Method::HEAD;");
                w.line("let _ = is_head;");
                w.line("let uri = parts.uri;");
                w.line("let headers = parts.headers;");
                w.line("let is_stream = kelva::transport::is_stream_request(&headers);");
                w.blank();

                let (static_routes, dynamic_routes): (Vec<_>, Vec<_>) = plans
                    .regular_routes
                    .iter()
                    .partition(|plan| plan.params.is_none() && is_static_route_path(&plan.route.path));

                if !static_routes.is_empty() {
                    w.block("match uri.path().trim_matches('/')", |w| {
                        for plan in &static_routes {
                            let trimmed = plan.route.path.trim_matches('/');
                            w.block(&format!("{trimmed:?} =>"), |w| {
                                self.emit_route_render_branch(w, plan, &plans.async_tasks);
                            });
                        }
                        w.line("_ => {}");
                    });
                    w.blank();
                }

                for plan in &dynamic_routes {
                    let header = if plan.params.is_some() {
                        format!(
                            "if let Some(mut __raw_params) = kelva::match_route_path({:?}, uri.path())",
                            plan.route.path
                        )
                    } else {
                        format!(
                            "if kelva::match_route_path({:?}, uri.path()).is_some()",
                            plan.route.path
                        )
                    };
                    w.block(&header, |w| {
                        if let Some(params) = &plan.params {
                            w.block_suffix(
                                &format!("let params = {}", params.struct_name),
                                ";",
                                |w| {
                                    for (field_ident, raw_key) in &params.fields {
                                        w.line_fmt(format_args!(
                                            "{field_ident}: __raw_params.remove({raw_key:?}).unwrap_or_default(),"
                                        ));
                                    }
                                },
                            );
                        }
                        self.emit_route_render_branch(w, plan, &plans.async_tasks);
                    });
                    w.blank();
                }

                for plan in &plans.not_found_routes {
                    w.block(
                        &format!(
                            "if kelva::match_not_found_prefix({:?}, uri.path())",
                            plan.route.path
                        ),
                        |w| {
                            if let Some(params) = &plan.params {
                                w.block_suffix(
                                    &format!("let params = {}", params.struct_name),
                                    ";",
                                    |w| {
                                        for (field_ident, _) in &params.fields {
                                            w.line_fmt(format_args!(
                                                "{field_ident}: String::new(),"
                                            ));
                                        }
                                    },
                                );
                            }
                            self.emit_route_render_branch(w, plan, &plans.async_tasks);
                        },
                    );
                    w.blank();
                }

                w.line("let _ = (handlers, handle_codec, headers, uri, is_stream, assets);");
                w.line("kelva::transport::status_response(kelva::http::StatusCode::NOT_FOUND)");
            },
        );
        w.blank();
    }

    pub(crate) fn emit_bind_app_macro(&self, w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        w.block("macro_rules! __bind_app", |w| {
            w.block_suffix("($app:ty) =>", ";", |w| {
                if plans.has_method_actions {
                    w.line(
                        "#[allow(clippy::all, clippy::pedantic, unused_variables, unused_mut, unused_qualifications, dead_code)]",
                    );
                    w.block("impl transport::__KelvaActions for $app", |w| {
                        for plan in &plans.rpc_plans {
                            if plan.action_idx.is_some() {
                                self.emit_bind_app_action_impl(w, plan);
                            }
                        }
                    });
                }

                w.line(
                    "#[allow(clippy::all, clippy::pedantic, unused_variables, unused_mut, unused_qualifications, dead_code)]",
                );
                w.block("impl ::kelva_hyper::KelvaService for $app", |w| {
                    w.block("fn default_asset_base(&self) -> &'static str", |w| {
                        w.line("transport::DEFAULT_ASSET_BASE");
                    });
                    w.blank();
                    w.line("fn handle(");
                    w.indent();
                    w.line("self: ::std::sync::Arc<Self>,");
                    w.line("req: ::kelva::http::Request<::kelva_hyper::Incoming>,");
                    w.line("runtime: ::std::sync::Arc<::kelva_hyper::ServerRuntime>,");
                    w.dedent();
                    w.block(
                        ") -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::kelva::http::Response<::kelva::transport::SsrStreamBody>> + ::std::marker::Send>>",
                        |w| {
                            w.block_suffix("::std::boxed::Box::pin(async move", ")", |w| {
                                w.line("transport::router_dispatch_with_assets(");
                                w.indent();
                                w.line("req,");
                                w.line("self,");
                                w.line("::std::sync::Arc::clone(&runtime.handle_codec),");
                                w.line("&runtime.assets,");
                                w.dedent();
                                w.line(").await");
                            });
                        },
                    );
                });
            });
        });
        w.line("pub(super) use __bind_app as bind_app;");
        w.blank();
    }

    fn emit_bind_app_action_impl(&self, w: &mut CodeWriter, plan: &RpcPlan<'_>) {
        let (Some(action_idx), Some(meta)) = (plan.action_idx, &plan.action_meta) else {
            return;
        };

        let target = format!("self.{}", meta.path);
        let emit_body = |w: &mut CodeWriter| {
            if meta.ctx.is_none() {
                w.line("let _ = __req_ctx;");
            }
            self.emit_action_call_and_encode(
                w,
                plan,
                meta,
                &target,
                "::kelva",
                "transport::__views",
            );
        };

        if meta.is_async {
            w.line_fmt(format_args!("fn __action_{action_idx}<'a>("));
            w.indent();
            w.line("&'a self,");
            for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                let rust_ty = self.bind_app_rpc_type(*pty);
                w.line_fmt(format_args!("{pname}: {rust_ty},"));
            }
            w.line("__req_ctx: &'a mut ::kelva::RequestContext,");
            w.dedent();
            w.block(
                ") -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::core::result::Result<::kelva::kbp::KbpBuilder, ::kelva::transport::RpcDispatchError>> + ::std::marker::Send + 'a>>",
                |w| {
                    w.block_suffix("::std::boxed::Box::pin(async move", ")", emit_body);
                },
            );
        } else {
            w.line_fmt(format_args!("fn __action_{action_idx}("));
            w.indent();
            w.line("&self,");
            for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                let rust_ty = self.bind_app_rpc_type(*pty);
                w.line_fmt(format_args!("{pname}: {rust_ty},"));
            }
            w.line("__req_ctx: &mut ::kelva::RequestContext,");
            w.dedent();
            w.block(
                ") -> ::core::result::Result<::kelva::kbp::KbpBuilder, ::kelva::transport::RpcDispatchError>",
                emit_body,
            );
        }
    }

    pub(crate) fn emit_document_head_helper(&self, w: &mut CodeWriter) {
        w.line("#[allow(clippy::too_many_arguments)]");
        w.line("fn write_document_head(");
        w.indent();
        w.line("ctx: &mut kelva::ssr::SsrContext,");
        w.line("default_title: &str,");
        w.line("default_description: Option<&str>,");
        w.line("head: Option<&kelva::DocumentHead>,");
        w.line("assets: &kelva::AssetConfig,");
        w.line("route_path: &str,");
        w.line("build_hash: u32,");
        w.line("events: &str,");
        w.dedent();
        w.block(")", |w| {
            w.line("kelva::transport::write_document_head(");
            w.indent();
            w.line("ctx,");
            w.line("default_title,");
            w.line("default_description,");
            w.line("head,");
            w.block_suffix("&kelva::transport::DocumentAssets", ",", |w| {
                w.line("config: assets,");
                w.line_fmt(format_args!(
                    "stylesheet: {},",
                    opt_str_literal(self.stylesheet_asset.as_deref())
                ));
                w.line("extra_stylesheets: &[],");
                w.line_fmt(format_args!("loader: {:?},", self.loader_asset));
                w.line_fmt(format_args!(
                    "nav: {},",
                    opt_str_literal(self.nav_asset.as_deref())
                ));
                w.line_fmt(format_args!(
                    "prefetch: {},",
                    opt_str_literal(self.prefetch_asset.as_deref())
                ));
                w.line("build_hash,");
                w.line("events,");
                w.line("route_path: Some(route_path),");
                w.line("preloads: &[],");
            });
            w.dedent();
            w.line(");");
        });
        w.blank();
    }

    fn emit_dev_props_branch(&self, w: &mut CodeWriter, plan: &RoutePlan<'_>) {
        let views = &self.views_module;

        w.line("#[cfg(any(debug_assertions, feature = \"dev-json\"))]");
        w.block("if kelva::transport::is_dev_props_request(&headers)", |w| {
            w.line("return kelva::transport::run_dev_props_route(");
            w.indent();
            w.block_suffix("kelva::transport::DevPropsMeta", ",", |w| {
                w.line_fmt(format_args!("route_path: {:?},", plan.route.path));
                w.line("assets: Some(assets),");
                w.line_fmt(format_args!("default_title: {:?},", plan.default_title));
                w.line_fmt(format_args!(
                    "default_description: {},",
                    opt_str_literal(plan.default_description.as_deref())
                ));
                w.line_fmt(format_args!(
                    "layout_header: {},",
                    opt_str_literal(plan.layout_header_key.as_deref())
                ));
                w.line_fmt(format_args!("not_found: {},", plan.route.not_found));
                w.line_fmt(format_args!("build_hash: {views}::BUILD_HASH,"));
            });
            w.line("headers,");
            w.line("uri,");
            w.line("is_stream,");
            w.line("client,");
            w.line("std::sync::Arc::clone(&handle_codec),");
            w.line_fmt(format_args!(
                "|ctx, title, desc, head| write_document_head(ctx, title, desc, head, assets, {:?}, {views}::BUILD_HASH, {:?}),",
                plan.route.path, plan.route_events_csv
            ));
            w.block_suffix("async move |page_ctx|", ",", |w| {
                emit_eager_route_and_layouts_load(w, plan, "handlers", true, &self.views_module);
            });
            if plan.layouts.is_empty() {
                w.line("|_, _, _| {},");
            } else {
                w.block_suffix("|__dev_lps, __dev_handles, __json|", ",", |w| {
                    if plan.loaded_layout_count == 0 {
                        w.line("let _ = (__dev_lps, __dev_handles);");
                    }
                    for (l_idx, step) in plan.layouts.iter().enumerate() {
                        if l_idx > 0 {
                            w.line("__json.push(',');");
                        }
                        if let Some(slot_idx) = step.loader_slot_idx {
                            w.block(
                                &format!("if let Some(__lp_ref) = __dev_lps.{slot_idx}.as_ref()"),
                                |w| {
                                    self.emit_dev_props_val_write(w, step.props_ir_ty, "__lp_ref");
                                },
                            );
                            w.block("else", |w| {
                                w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
                            });
                        } else if step.empty_props_expr.is_some()
                            && let IrType::Struct(sid) = step.props_ir_ty
                            && self.names.struct_names.contains_key(&sid)
                        {
                            w.line_fmt(format_args!(
                                "__json.push_str(\"{{\\\"Struct\\\":{{\\\"schema_id\\\":{sid},\\\"fields\\\":[]}}}}\");"
                            ));
                        } else {
                            w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
                        }
                    }
                });
            }
            w.dedent();
            w.line(").await;");
        });
    }

    fn emit_dev_props_val_write(&self, w: &mut CodeWriter, ty: IrType, val_ref: &str) {
        match ty {
            IrType::Timestamp => {
                w.line_fmt(format_args!(
                    "kelva::ssr::dev_json::write_dev_val_timestamp(__json, *({val_ref}));"
                ));
            }
            IrType::Bytes => {
                w.line_fmt(format_args!(
                    "kelva::ssr::dev_json::write_dev_val_bytes(__json, ({val_ref}).as_slice());"
                ));
            }
            IrType::Struct(sid) if !self.names.struct_names.contains_key(&sid) => {
                w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
            }
            IrType::TaggedEnum(sid) if !self.names.enum_names.contains_key(&sid) => {
                w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
            }
            IrType::Union(sid) if !self.names.union_names.contains_key(&sid) => {
                w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
            }
            IrType::Tuple(_) => {
                w.line("kelva::ssr::dev_json::write_dev_val_null(__json);");
            }
            _ => {
                w.line_fmt(format_args!(
                    "kelva::ssr::ToDevIrJson::write_dev_ir_json_with_handles({val_ref}, __dev_handles, __json);"
                ));
            }
        }
    }

    fn emit_route_render_branch(
        &self,
        w: &mut CodeWriter,
        plan: &RoutePlan<'_>,
        async_tasks: &[AsyncTaskPlan<'_>],
    ) {
        w.line_fmt(format_args!(
            "let client = kelva::transport::resolve_client_id(&headers, SECURE_COOKIE, &handle_codec, {});",
            plan.uses_handles
        ));
        self.emit_dev_props_branch(w, plan);

        let views = &self.views_module;
        let total_async_tasks = plan.page_async_tasks.len() + plan.layout_async_tasks.len();
        let has_any_async = total_async_tasks > 0;
        let channel_cap = 8 + total_async_tasks;
        let layout_chain_lit = format_str_slice_literal(
            &plan
                .layouts
                .iter()
                .map(|l| l.comp_snake.as_str())
                .collect::<Vec<_>>(),
        );
        let head_closure = format!(
            "|ctx, title, desc, head| write_document_head(ctx, title, desc, head, assets, {:?}, {views}::BUILD_HASH, {:?}),",
            plan.route.path, plan.route_events_csv
        );

        let emit_route_meta = |w: &mut CodeWriter, static_head_expr: &str| {
            w.block_suffix("kelva::transport::RouteMeta", ",", |w| {
                w.line_fmt(format_args!("route_path: Some({:?}),", plan.route.path));
                w.line("assets: Some(assets),");
                w.line_fmt(format_args!("default_title: {:?},", plan.default_title));
                w.line_fmt(format_args!(
                    "default_description: {},",
                    opt_str_literal(plan.default_description.as_deref())
                ));
                w.line_fmt(format_args!("static_head: {static_head_expr},"));
                w.line_fmt(format_args!(
                    "layout_header: {},",
                    opt_str_literal(plan.layout_header_key.as_deref())
                ));
                w.line_fmt(format_args!("layout_chain: {layout_chain_lit},"));
                w.line_fmt(format_args!("events: {:?},", plan.route_events_csv));
                w.line_fmt(format_args!("not_found: {},", plan.route.not_found));
                w.line_fmt(format_args!("build_hash: {views}::BUILD_HASH,"));
                w.line_fmt(format_args!("channel_capacity: {channel_cap},"));
                w.line("cache_control: None,");
                w.line("cache_ttl_secs: None,");
                w.line_fmt(format_args!("uses_handles: {},", plan.uses_handles));
            });
        };

        match plan.route.flush_policy {
            IrFlushPolicy::AfterGuard if !has_any_async => {
                w.line("return kelva::transport::run_after_guard_route(");
                w.indent();
                emit_route_meta(w, "None");
                w.line("headers,");
                w.line("uri,");
                w.line("is_stream,");
                w.line("client,");
                w.line("handle_codec,");
                w.line(&head_closure);
                w.block_suffix("async move |page_ctx|", ",", |w| {
                    emit_eager_route_and_layouts_load(w, plan, "handlers", false, views);
                });
                w.block_suffix("|ctx, __loaded, is_stream, swap_depth|", ",", |w| {
                    w.line("if is_head { return; }");
                    if plan.loaded_layout_count > 0 {
                        w.line("let (props, __lps) = __loaded;");
                    } else {
                        w.line("let props = __loaded;");
                    }
                    self.emit_depth_aware_render(w, "ctx", "props", false, plan);
                });
                w.dedent();
                w.line(").await;");
            }
            IrFlushPolicy::AfterGuard => {
                w.line("let __actor_hash = client.actor_hash;");
                w.line("let __load_handlers = std::sync::Arc::clone(&handlers);");
                w.line("let __task_headers = headers.clone();");
                w.line("let __task_uri = uri.clone();");
                w.line("let __task_codec = std::sync::Arc::clone(&handle_codec);");
                w.line("return kelva::transport::run_after_guard_streaming_route(");
                w.indent();
                emit_route_meta(w, "None");
                w.line("headers,");
                w.line("uri,");
                w.line("is_stream,");
                w.line("client,");
                w.line("handle_codec,");
                w.line(&head_closure);
                w.block_suffix("async move |page_ctx|", ",", |w| {
                    emit_eager_route_and_layouts_load(w, plan, "__load_handlers", false, views);
                });
                w.block_suffix(
                    "move |mut ctx, __loaded, is_stream, swap_depth, tx| async move",
                    ",",
                    |w| {
                        w.line("if is_head { return; }");
                        if plan.loaded_layout_count > 0 {
                            w.line("let (props, __lps) = __loaded;");
                        } else {
                            w.line("let props = __loaded;");
                        }
                        self.emit_depth_aware_render(w, "&mut ctx", "&props", false, plan);
                        self.emit_post_render_flush_and_async(
                            w,
                            plan,
                            async_tasks,
                            "__task_headers",
                            "__task_uri",
                            "__task_codec",
                        );
                    },
                );
                w.dedent();
                w.line(").await;");
            }
            IrFlushPolicy::ImmediateHead if plan.dynamic_head => {
                let needs_task_ctx = has_any_async || plan.loaded_layout_count > 0;
                if needs_task_ctx {
                    w.line("let __actor_hash = client.actor_hash;");
                    w.line("let __load_handlers = std::sync::Arc::clone(&handlers);");
                    w.line("let __task_headers = headers.clone();");
                    w.line("let __task_uri = uri.clone();");
                }
                if has_any_async {
                    w.line("let __task_codec = std::sync::Arc::clone(&handle_codec);");
                }
                let load_handlers = if needs_task_ctx {
                    "__load_handlers"
                } else {
                    "handlers"
                };
                w.line("return kelva::transport::run_after_guard_streaming_route(");
                w.indent();
                emit_route_meta(w, "None");
                w.line("headers,");
                w.line("uri,");
                w.line("is_stream,");
                w.line("client,");
                w.line("handle_codec,");
                w.line(&head_closure);
                w.block_suffix("async move |page_ctx|", ",", |w| {
                    let args = if plan.params.is_some() {
                        "page_ctx, params"
                    } else {
                        "page_ctx"
                    };
                    if let Some(layout_head) = &plan.static_head {
                        let head_expr = build_document_head_expr(layout_head);
                        w.line_fmt(format_args!("let __layout_head = {head_expr};"));
                        w.line_fmt(format_args!(
                            "Routes::{}({load_handlers}.as_ref(), {args}).await.map(|__out| __out.with_layout_head(&__layout_head))",
                            plan.method_name
                        ));
                    } else {
                        w.line_fmt(format_args!(
                            "Routes::{}({load_handlers}.as_ref(), {args}).await",
                            plan.method_name
                        ));
                    }
                });
                w.block_suffix(
                    "move |mut ctx, props, is_stream, swap_depth, tx| async move",
                    ",",
                    |w| {
                        w.line("if is_head { return; }");
                        let leaf_depth = plan.layouts.len();
                        w.block("if is_stream", |w| {
                            if leaf_depth == 0 {
                                w.line("let _ = swap_depth;");
                                self.emit_leaf_render_call(w, "&mut ctx", "&props", plan);
                            } else {
                                w.block("match swap_depth", |w| {
                                    for start_depth in 0..leaf_depth {
                                        w.block(&format!("{start_depth} =>"), |w| {
                                            emit_streaming_layout_loaders(
                                                w,
                                                plan,
                                                start_depth,
                                                "__task_headers",
                                                "__task_uri",
                                                views,
                                                true,
                                            );
                                            self.emit_nested_layout_render(
                                                w,
                                                "&mut ctx",
                                                "&props",
                                                true,
                                                start_depth,
                                                plan,
                                            );
                                        });
                                    }
                                    w.block("_ =>", |w| {
                                        w.block_suffix(
                                            &format!("ctx.with_frame({leaf_depth}u16, |ctx|"),
                                            ");",
                                            |w| {
                                                self.emit_leaf_render_call(
                                                    w, "ctx", "&props", plan,
                                                );
                                            },
                                        );
                                    });
                                });
                            }
                        });
                        w.block("else", |w| {
                            w.line("if tx.send(ctx.take_html_bytes()).await.is_err() { return; }");
                            emit_streaming_layout_loaders(
                                w,
                                plan,
                                0,
                                "__task_headers",
                                "__task_uri",
                                views,
                                false,
                            );
                            self.emit_nested_layout_render(w, "&mut ctx", "&props", true, 0, plan);
                        });
                        self.emit_post_render_flush_and_async(
                            w,
                            plan,
                            async_tasks,
                            "__task_headers",
                            "__task_uri",
                            "__task_codec",
                        );
                    },
                );
                w.dedent();
                w.line(").await;");
            }
            IrFlushPolicy::ImmediateHead => {
                let method_name = &plan.method_name;
                let route_call_args = if plan.params.is_some() {
                    "&mut __page_ctx, params"
                } else {
                    "&mut __page_ctx"
                };
                w.line("let __actor_hash = client.actor_hash;");
                w.line("let __head_assets = assets.clone();");
                let static_head_arg = if let Some(sh) = &plan.static_head {
                    let head_expr = build_document_head_expr(sh);
                    w.line_fmt(format_args!("let __static_head = {head_expr};"));
                    "Some(&__static_head)"
                } else {
                    "None"
                };
                w.line("return kelva::transport::run_immediate_head_route(");
                w.indent();
                emit_route_meta(w, static_head_arg);
                w.line("is_stream,");
                w.line("client,");
                w.line("std::sync::Arc::clone(&handle_codec),");
                w.line_fmt(format_args!(
                    "move |ctx, title, desc, head| write_document_head(ctx, title, desc, head, &__head_assets, {:?}, {views}::BUILD_HASH, {:?}),",
                    plan.route.path, plan.route_events_csv
                ));
                w.block_suffix("move |mut ctx, tx| async move", ",", |w| {
                    w.line("if is_head { return; }");
                    w.block_suffix("let __loaded_res =", ";", |w| {
                        w.line(
                            "let mut __page_ctx = kelva::PageContext::new(&mut ctx, headers.clone(), uri.clone(), __actor_hash);",
                        );
                        w.line_fmt(format_args!(
                            "Routes::{method_name}(handlers.as_ref(), {route_call_args}).await"
                        ));
                    });
                    w.block("match __loaded_res", |w| {
                        w.block("Ok(props) =>", |w| {
                            w.block("if is_stream", |w| {
                                if plan.layouts.is_empty() {
                                    self.emit_leaf_render_call(w, "&mut ctx", "&props", plan);
                                } else {
                                    emit_streaming_layout_loaders(
                                        w, plan, 0, "headers", "uri", views, true,
                                    );
                                    self.emit_nested_layout_render(
                                        w, "&mut ctx", "&props", true, 0, plan,
                                    );
                                }
                            });
                            w.block("else", |w| {
                                emit_streaming_layout_loaders(
                                    w, plan, 0, "headers", "uri", views, false,
                                );
                                self.emit_nested_layout_render(
                                    w, "&mut ctx", "&props", true, 0, plan,
                                );
                            });
                            self.emit_post_render_flush_and_async(
                                w,
                                plan,
                                async_tasks,
                                "headers",
                                "uri",
                                "handle_codec",
                            );
                        });
                        w.block("Err(__err) =>", |w| {
                            w.line(
                                "if __err.status().is_server_error() { eprintln!(\"Route error ({}): {}\", __err.status(), __err.message()); }",
                            );
                            w.block("if is_stream", |w| {
                                w.line(
                                    "let _ = tx.send(kelva::ssr::encode_boundary_error(0, __err.public_message())).await;",
                                );
                                w.line("let _ = tx.send(kelva::ssr::encode_stream_end()).await;");
                            });
                            w.block("else", |w| {
                                emit_inline_html_error(w, "ctx", "tx", true, None);
                            });
                        });
                    });
                });
                w.dedent();
                w.line(");");
            }
        }
    }

    fn emit_depth_aware_render(
        &self,
        w: &mut CodeWriter,
        ctx_expr: &str,
        props_ref: &str,
        lp_is_owned: bool,
        plan: &RoutePlan<'_>,
    ) {
        let leaf_depth = plan.layouts.len();
        let ctx_ident = ctx_expr.trim_start_matches("&mut ");
        w.block("if is_stream", |w| {
            if leaf_depth == 0 {
                w.line("let _ = swap_depth;");
                self.emit_leaf_render_call(w, ctx_expr, props_ref, plan);
            } else {
                w.block("match swap_depth", |w| {
                    for start_depth in 0..leaf_depth {
                        w.block(&format!("{start_depth} =>"), |w| {
                            for step in &plan.layouts[start_depth..] {
                                if let Some(slot_idx) = step.loader_slot_idx {
                                    w.line_fmt(format_args!(
                                        "let Some(__lp_{slot_idx}) = __lps.{slot_idx}.as_ref() else {{ return; }};"
                                    ));
                                }
                            }
                            self.emit_nested_layout_render(
                                w,
                                ctx_expr,
                                props_ref,
                                lp_is_owned,
                                start_depth,
                                plan,
                            );
                        });
                    }
                    w.block("_ =>", |w| {
                        w.block_suffix(
                            &format!("{ctx_ident}.with_frame({leaf_depth}u16, |ctx|"),
                            ");",
                            |w| {
                                self.emit_leaf_render_call(w, "ctx", props_ref, plan);
                            },
                        );
                    });
                });
            }
        });
        w.block("else", |w| {
            for step in &plan.layouts {
                if let Some(slot_idx) = step.loader_slot_idx {
                    w.line_fmt(format_args!(
                        "let Some(__lp_{slot_idx}) = __lps.{slot_idx}.as_ref() else {{ return; }};"
                    ));
                }
            }
            self.emit_nested_layout_render(w, ctx_expr, props_ref, lp_is_owned, 0, plan);
        });
    }

    fn emit_leaf_render_call(
        &self,
        w: &mut CodeWriter,
        ctx_expr: &str,
        props_ref: &str,
        plan: &RoutePlan<'_>,
    ) {
        let views = &self.views_module;
        let comp_snake = &plan.comp_snake;
        if plan.comp_has_slot {
            w.line_fmt(format_args!(
                "{views}::render_{comp_snake}({ctx_expr}, {props_ref}, |_| {{}});"
            ));
        } else {
            w.line_fmt(format_args!(
                "{views}::render_{comp_snake}({ctx_expr}, {props_ref});"
            ));
        }
    }

    fn emit_nested_layout_render(
        &self,
        w: &mut CodeWriter,
        ctx_expr: &str,
        props_ref: &str,
        lp_is_owned: bool,
        layout_pos: usize,
        plan: &RoutePlan<'_>,
    ) {
        let views = &self.views_module;
        let ctx_ident = ctx_expr.trim_start_matches("&mut ");
        if let Some(step) = plan.layouts.get(layout_pos) {
            let props_arg = if let Some(slot_idx) = step.loader_slot_idx {
                if lp_is_owned {
                    format!("&__lp_{slot_idx}")
                } else {
                    format!("__lp_{slot_idx}")
                }
            } else if let Some(expr) = &step.empty_props_expr {
                format!("&{expr}")
            } else {
                "&()".to_owned()
            };
            let next_depth = layout_pos + 1;
            let emit_layout_call = |w: &mut CodeWriter, c_expr: &str| {
                if step.has_slot {
                    w.block_suffix(
                        &format!(
                            "{views}::render_{}({c_expr}, {props_arg}, |ctx|",
                            step.comp_snake
                        ),
                        ");",
                        |w| {
                            if next_depth < plan.layouts.len() {
                                let open_slot = format!(
                                    "<div {}=\"{next_depth}\" style=\"display:contents\" {}=\"{}\">",
                                    wire::ATTR_SLOT_DEPTH,
                                    wire::ATTR_LAYOUT_ID,
                                    step.comp_snake
                                );
                                w.line_fmt(format_args!("ctx.write_raw(b{open_slot:?});"));
                                self.emit_nested_layout_render(
                                    w,
                                    "ctx",
                                    props_ref,
                                    lp_is_owned,
                                    next_depth,
                                    plan,
                                );
                                w.line("ctx.write_raw(b\"</div>\");");
                            } else {
                                self.emit_nested_layout_render(
                                    w,
                                    "ctx",
                                    props_ref,
                                    lp_is_owned,
                                    next_depth,
                                    plan,
                                );
                            }
                        },
                    );
                } else {
                    w.line_fmt(format_args!(
                        "{views}::render_{}({c_expr}, {props_arg});",
                        step.comp_snake
                    ));
                    self.emit_nested_layout_render(
                        w,
                        c_expr,
                        props_ref,
                        lp_is_owned,
                        next_depth,
                        plan,
                    );
                }
            };
            if layout_pos == 0 {
                emit_layout_call(w, ctx_expr);
            } else {
                w.block_suffix(
                    &format!("{ctx_ident}.with_frame({layout_pos}u16, |ctx|"),
                    ");",
                    |w| {
                        emit_layout_call(w, "ctx");
                    },
                );
            }
        } else {
            let view_attr = wire::ATTR_VIEW;
            let depth_attr = wire::ATTR_SLOT_DEPTH;
            let open_tag = match (&plan.layout_header_key, plan.layouts.last()) {
                (Some(layout_key), Some(parent_layout)) => {
                    let layout_attr = wire::ATTR_LAYOUT;
                    let layout_id_attr = wire::ATTR_LAYOUT_ID;
                    format!(
                        "<div {view_attr}=\"1\" {depth_attr}=\"{layout_pos}\" style=\"display:contents\" {layout_attr}=\"{layout_key}\" {layout_id_attr}=\"{}\">",
                        parent_layout.comp_snake
                    )
                }
                (Some(layout_key), None) => {
                    let layout_attr = wire::ATTR_LAYOUT;
                    format!(
                        "<div {view_attr}=\"1\" {depth_attr}=\"{layout_pos}\" style=\"display:contents\" {layout_attr}=\"{layout_key}\">"
                    )
                }
                (None, _) => {
                    format!(
                        "<div {view_attr}=\"1\" {depth_attr}=\"{layout_pos}\" style=\"display:contents\">"
                    )
                }
            };
            w.line_fmt(format_args!("{ctx_ident}.write_raw(b{open_tag:?});"));
            if layout_pos == 0 {
                self.emit_leaf_render_call(w, ctx_expr, props_ref, plan);
            } else {
                w.block_suffix(
                    &format!("{ctx_ident}.with_frame({layout_pos}u16, |ctx|"),
                    ");",
                    |w| {
                        self.emit_leaf_render_call(w, "ctx", props_ref, plan);
                    },
                );
            }
            w.line_fmt(format_args!("{ctx_ident}.write_raw(b\"</div>\");"));
        }
    }

    fn emit_post_render_flush_and_async(
        &self,
        w: &mut CodeWriter,
        plan: &RoutePlan<'_>,
        async_tasks: &[AsyncTaskPlan<'_>],
        headers_var: &str,
        uri_var: &str,
        codec_var: &str,
    ) {
        let has_page_async = !plan.page_async_tasks.is_empty();
        let has_layout_async = !plan.layout_async_tasks.is_empty();

        if !has_page_async && !has_layout_async {
            w.block("if is_stream", |w| {
                w.line("let _ = tx.send(ctx.take_stream_chunks(true)).await;");
            });
            w.block("else", |w| {
                w.line("ctx.write_kbp_script_tag();");
                emit_close_html_and_flush(w);
            });
            return;
        }

        if !has_page_async && has_layout_async {
            w.block("if is_stream", |w| {
                w.line("let _ = tx.send(ctx.take_stream_chunks(true)).await;");
            });
            w.block("else", |w| {
                w.line("ctx.write_kbp_script_tag();");
                w.line("let _ = tx.send(ctx.take_html_bytes()).await;");
                w.line("let mut __async_handles = Vec::new();");
                for &task_idx in &plan.layout_async_tasks {
                    self.emit_spawn_async_task(
                        w,
                        async_tasks,
                        task_idx,
                        false,
                        "tx",
                        "handlers",
                        headers_var,
                        uri_var,
                        codec_var,
                        &mut std::collections::HashSet::new(),
                    );
                }
                emit_await_async_handles(w);
                emit_close_html_and_flush(w);
            });
            return;
        }

        w.block("if is_stream", |w| {
            w.line("let _ = tx.send(ctx.take_stream_chunks(false)).await;");
        });
        w.block("else", |w| {
            w.line("ctx.write_kbp_script_tag();");
            w.line("let _ = tx.send(ctx.take_html_bytes()).await;");
        });
        w.line("let mut __async_handles = Vec::new();");

        for &task_idx in &plan.page_async_tasks {
            self.emit_spawn_async_task(
                w,
                async_tasks,
                task_idx,
                true,
                "tx",
                "handlers",
                headers_var,
                uri_var,
                codec_var,
                &mut std::collections::HashSet::new(),
            );
        }

        if has_layout_async {
            w.block("if !is_stream", |w| {
                for &task_idx in &plan.layout_async_tasks {
                    self.emit_spawn_async_task(
                        w,
                        async_tasks,
                        task_idx,
                        false,
                        "tx",
                        "handlers",
                        headers_var,
                        uri_var,
                        codec_var,
                        &mut std::collections::HashSet::new(),
                    );
                }
            });
        }

        emit_await_async_handles(w);
        w.block("if is_stream", |w| {
            w.line("let _ = tx.send(kelva::ssr::encode_stream_end()).await;");
        });
        w.block("else", emit_close_html_and_flush);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_spawn_async_task(
        &self,
        w: &mut CodeWriter,
        async_tasks: &[AsyncTaskPlan<'_>],
        task_idx: usize,
        supports_stream: bool,
        tx_var: &str,
        handlers_var: &str,
        headers_var: &str,
        uri_var: &str,
        codec_var: &str,
        active_tasks: &mut std::collections::HashSet<usize>,
    ) {
        if !active_tasks.insert(task_idx) {
            return;
        }
        let task_plan = &async_tasks[task_idx];
        let views = &self.views_module;
        let slot_id = task_plan.task.slot_id;
        let method = &task_plan.method_name;
        let comp_snake = &task_plan.comp_snake;
        let has_children = task_plan
            .child_async_tasks
            .iter()
            .any(|id| !active_tasks.contains(id));

        w.block("", |w| {
            w.line_fmt(format_args!("let __tx = {tx_var}.clone();"));
            w.line_fmt(format_args!(
                "let __handlers = std::sync::Arc::clone(&{handlers_var});"
            ));
            w.line_fmt(format_args!(
                "let __codec = std::sync::Arc::clone(&{codec_var});"
            ));
            w.line_fmt(format_args!("let __headers = {headers_var}.clone();"));
            w.line_fmt(format_args!("let __uri = {uri_var}.clone();"));
            w.block_suffix("__async_handles.push(tokio::spawn(async move", "));", |w| {
                let codec_arg = if has_children {
                    "std::sync::Arc::clone(&__codec)"
                } else {
                    "__codec"
                };
                let headers_arg = if has_children {
                    "__headers.clone()"
                } else {
                    "__headers"
                };
                let uri_arg = if has_children {
                    "__uri.clone()"
                } else {
                    "__uri"
                };
                w.line_fmt(format_args!(
                    "let mut delta_ctx = kelva::ssr::SsrContext::with_handles(16u16.saturating_add({slot_id}), {views}::BUILD_HASH, {codec_arg}, __actor_hash);"
                ));
                w.block_suffix("let __task_res =", ";", |w| {
                    w.line_fmt(format_args!(
                        "let mut __page_ctx = kelva::PageContext::new(&mut delta_ctx, {headers_arg}, {uri_arg}, __actor_hash);"
                    ));
                    w.line_fmt(format_args!(
                        "Routes::{method}(__handlers.as_ref(), &mut __page_ctx).await"
                    ));
                });
                let html_delta_call = if task_plan.events_csv.is_empty() {
                    format!("delta_ctx.take_async_delta_html({slot_id})")
                } else {
                    format!(
                        "delta_ctx.take_async_delta_html_with_events({slot_id}, {:?})",
                        task_plan.events_csv
                    )
                };
                w.block("match __task_res", |w| {
                    w.block("Ok(__task_props) =>", |w| {
                        if task_plan.comp_has_slot {
                            w.line_fmt(format_args!(
                                "{views}::render_{comp_snake}(&mut delta_ctx, &__task_props, |_| {{}});"
                            ));
                        } else {
                            w.line_fmt(format_args!(
                                "{views}::render_{comp_snake}(&mut delta_ctx, &__task_props);"
                            ));
                        }
                        if supports_stream {
                            w.block("let __chunk = if is_stream", |w| {
                                w.line_fmt(format_args!(
                                    "delta_ctx.take_async_delta_stream({slot_id})"
                                ));
                            });
                            w.block_suffix("else", ";", |w| {
                                w.line(&html_delta_call);
                            });
                            w.line("let _ = __tx.send(__chunk).await;");
                        } else {
                            w.line_fmt(format_args!(
                                "let _ = __tx.send({html_delta_call}).await;"
                            ));
                        }
                        if has_children {
                            w.line("let mut __async_handles = Vec::new();");
                            for &child_idx in &task_plan.child_async_tasks {
                                self.emit_spawn_async_task(
                                    w,
                                    async_tasks,
                                    child_idx,
                                    supports_stream,
                                    "__tx",
                                    "__handlers",
                                    "__headers",
                                    "__uri",
                                    "__codec",
                                    active_tasks,
                                );
                            }
                            emit_await_async_handles(w);
                        }
                    });
                    w.block("Err(__err) =>", |w| {
                        w.line_fmt(format_args!(
                            "if __err.status().is_server_error() {{ eprintln!(\"Async slot {slot_id} error ({{}}): {{}}\", __err.status(), __err.message()); }}"
                        ));
                        if supports_stream {
                            w.block("if is_stream", |w| {
                                w.line_fmt(format_args!(
                                    "let _ = __tx.send(kelva::ssr::encode_boundary_error({slot_id}, __err.public_message())).await;"
                                ));
                            });
                            w.block("else", |w| {
                                emit_inline_html_error(
                                    w,
                                    "delta_ctx",
                                    "__tx",
                                    false,
                                    Some(slot_id),
                                );
                            });
                        } else {
                            emit_inline_html_error(w, "delta_ctx", "__tx", false, Some(slot_id));
                        }
                    });
                });
            });
        });

        active_tasks.remove(&task_idx);
    }
}

fn emit_eager_route_and_layouts_load(
    w: &mut CodeWriter,
    plan: &RoutePlan<'_>,
    handlers_var: &str,
    always_pair: bool,
    views_module: &str,
) {
    let route_call_args = if plan.params.is_some() {
        "page_ctx, params"
    } else {
        "page_ctx"
    };
    let has_loaded_layouts = plan.loaded_layout_count > 0;

    if has_loaded_layouts && !plan.uses_handles {
        emit_concurrent_eager_load(w, plan, handlers_var, route_call_args, views_module);
        return;
    }

    if plan.dynamic_head {
        w.line_fmt(format_args!(
            "let __out = Routes::{}({handlers_var}.as_ref(), {route_call_args}).await?;",
            plan.method_name
        ));
        if let Some(layout_head) = &plan.static_head {
            let head_expr = build_document_head_expr(layout_head);
            w.line_fmt(format_args!(
                "let __out = __out.with_layout_head(&{head_expr});"
            ));
        }
        if !has_loaded_layouts {
            if always_pair {
                w.line("Ok(__out.map_props(|__p| (__p, ())))");
            } else {
                w.line("Ok(__out)");
            }
            return;
        }
        w.block("match __out", |w| {
            w.line(
                "kelva::RouteOutput::Redirect { status, location, headers } => Ok(kelva::RouteOutput::Redirect { status, location, headers }),",
            );
            w.block(
                "kelva::RouteOutput::Render { props, head, status, headers } =>",
                |w| {
                    let lp_tuple = emit_eager_layout_bindings(w, plan, handlers_var);
                    w.line_fmt(format_args!(
                        "Ok(kelva::RouteOutput::Render {{ props: (props, {lp_tuple}), head, status, headers }})"
                    ));
                },
            );
        });
    } else {
        w.line_fmt(format_args!(
            "let __props = Routes::{}({handlers_var}.as_ref(), {route_call_args}).await?;",
            plan.method_name
        ));
        if !has_loaded_layouts {
            if always_pair {
                emit_static_route_output(w, plan, "(__props, ())");
            } else {
                emit_static_route_output(w, plan, "__props");
            }
            return;
        }
        let lp_tuple = emit_eager_layout_bindings(w, plan, handlers_var);
        emit_static_route_output(w, plan, &format!("(__props, {lp_tuple})"));
    }
}

fn build_document_head_expr(head: &IrStaticHead) -> String {
    let mut expr = if head.title.is_empty() {
        String::from("kelva::DocumentHead::default()")
    } else {
        format!("kelva::DocumentHead::with_title({:?})", head.title)
    };
    if let Some(description) = &head.description {
        let _ = write!(expr, ".with_description({description:?})");
    }
    if let Some(canonical) = &head.canonical {
        let _ = write!(expr, ".with_canonical({canonical:?})");
    }
    for (name, content) in &head.meta {
        let _ = write!(expr, ".with_meta({name:?}, {content:?})");
    }
    for (prop, content) in &head.meta_properties {
        let _ = write!(expr, ".with_property({prop:?}, {content:?})");
    }
    expr
}

fn emit_static_route_output(w: &mut CodeWriter, plan: &RoutePlan<'_>, props_expr: &str) {
    let Some(sh) = &plan.static_head else {
        w.line_fmt(format_args!("Ok(kelva::RouteOutput::new({props_expr}))"));
        return;
    };
    let head_expr = build_document_head_expr(sh);
    w.line_fmt(format_args!(
        "Ok(kelva::RouteOutput::with_head({props_expr}, {head_expr}))"
    ));
}

fn emit_concurrent_eager_load(
    w: &mut CodeWriter,
    plan: &RoutePlan<'_>,
    handlers_var: &str,
    route_call_args: &str,
    views_module: &str,
) {
    w.line("let __req_headers = page_ctx.headers().clone();");
    w.line("let __req_uri = page_ctx.uri().clone();");
    w.line("let __actor_hash = page_ctx.actor_hash();");
    w.line("let __swap_depth = page_ctx.swap_depth();");

    let mut layout_entries = Vec::with_capacity(plan.loaded_layout_count);
    for (depth, step) in plan.layouts.iter().enumerate() {
        if let (Some(loader), Some(slot_idx)) = (&step.loader_method, step.loader_slot_idx) {
            w.line_fmt(format_args!(
                "let mut __lp_ssr_{slot_idx} = kelva::SsrContext::new(0, {views_module}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "let mut __lp_ctx_{slot_idx} = kelva::PageContext::new(&mut __lp_ssr_{slot_idx}, __req_headers.clone(), __req_uri.clone(), __actor_hash).with_swap_depth(__swap_depth);"
            ));
            layout_entries.push((depth, loader.as_str(), slot_idx));
        }
    }

    let res_names: Vec<String> = layout_entries
        .iter()
        .map(|(_, _, slot_idx)| format!("__lp_res_{slot_idx}"))
        .collect();
    w.line_fmt(format_args!(
        "let (__page_res, {}) = tokio::join!(",
        res_names.join(", ")
    ));
    w.indent();
    w.line_fmt(format_args!(
        "Routes::{}({handlers_var}.as_ref(), {route_call_args}),",
        plan.method_name
    ));
    for &(depth, loader, slot_idx) in &layout_entries {
        w.line_fmt(format_args!(
            "async {{ if !is_stream || __swap_depth <= {depth} {{ Routes::{loader}({handlers_var}.as_ref(), &mut __lp_ctx_{slot_idx}).await.map(Some) }} else {{ Ok(None) }} }},"
        ));
    }
    w.dedent();
    w.line(");");

    for &(_, _, slot_idx) in &layout_entries {
        w.line_fmt(format_args!(
            "kelva::transport::apply_extra_headers(page_ctx.response_headers_mut(), __lp_ctx_{slot_idx}.take_response_headers());"
        ));
    }

    let lp_vars: Vec<String> = layout_entries
        .iter()
        .map(|(_, _, slot_idx)| format!("__lp_{slot_idx}"))
        .collect();
    let lp_tuple = if lp_vars.len() == 1 {
        format!("({},)", lp_vars[0])
    } else {
        format!("({})", lp_vars.join(", "))
    };

    if plan.dynamic_head {
        w.line("let __page_out = __page_res?;");
        if let Some(layout_head) = &plan.static_head {
            let head_expr = build_document_head_expr(layout_head);
            w.line_fmt(format_args!(
                "let __page_out = __page_out.with_layout_head(&{head_expr});"
            ));
        }
        w.block("match __page_out", |w| {
            w.line(
                "kelva::RouteOutput::Redirect { status, location, headers } => Ok(kelva::RouteOutput::Redirect { status, location, headers }),",
            );
            w.block(
                "kelva::RouteOutput::Render { props, head, status, headers } =>",
                |w| {
                    for &(_, _, slot_idx) in &layout_entries {
                        w.line_fmt(format_args!("let __lp_{slot_idx} = __lp_res_{slot_idx}?;"));
                    }
                    w.line_fmt(format_args!(
                        "Ok(kelva::RouteOutput::Render {{ props: (props, {lp_tuple}), head, status, headers }})"
                    ));
                },
            );
        });
    } else {
        w.line("let __props = __page_res?;");
        for &(_, _, slot_idx) in &layout_entries {
            w.line_fmt(format_args!("let __lp_{slot_idx} = __lp_res_{slot_idx}?;"));
        }
        emit_static_route_output(w, plan, &format!("(__props, {lp_tuple})"));
    }
}

fn emit_eager_layout_bindings(
    w: &mut CodeWriter,
    plan: &RoutePlan<'_>,
    handlers_var: &str,
) -> String {
    let mut vars = Vec::with_capacity(plan.loaded_layout_count);
    for (depth, step) in plan.layouts.iter().enumerate() {
        if let (Some(loader), Some(slot_idx)) = (&step.loader_method, step.loader_slot_idx) {
            w.block(
                &format!("let __lp_{slot_idx} = if !is_stream || page_ctx.swap_depth() <= {depth}"),
                |w| {
                    w.line_fmt(format_args!(
                        "Some(Routes::{loader}({handlers_var}.as_ref(), page_ctx).await?)"
                    ));
                },
            );
            w.block_suffix("else", ";", |w| {
                w.line("None");
            });
            vars.push(format!("__lp_{slot_idx}"));
        }
    }
    if vars.len() == 1 {
        format!("({},)", vars[0])
    } else {
        format!("({})", vars.join(", "))
    }
}

fn emit_streaming_layout_loaders(
    w: &mut CodeWriter,
    plan: &RoutePlan<'_>,
    start_depth: usize,
    headers_var: &str,
    uri_var: &str,
    views_module: &str,
    is_stream_error: bool,
) {
    let loaders: Vec<(&str, usize)> = plan
        .layouts
        .get(start_depth..)
        .unwrap_or(&[])
        .iter()
        .filter_map(|step| step.loader_method.as_deref().zip(step.loader_slot_idx))
        .collect();

    let emit_layout_err = |w: &mut CodeWriter| {
        w.line(
            "if __err.status().is_server_error() { eprintln!(\"Layout error ({}): {}\", __err.status(), __err.message()); }",
        );
        if is_stream_error {
            w.line(
                "let _ = tx.send(kelva::ssr::encode_boundary_error(0, __err.public_message())).await;",
            );
            w.line("let _ = tx.send(kelva::ssr::encode_stream_end()).await;");
        } else {
            emit_inline_html_error(w, "ctx", "tx", true, None);
        }
        w.line("return;");
    };

    if !plan.uses_handles && loaders.len() > 1 {
        for &(_, slot_idx) in &loaders {
            w.line_fmt(format_args!(
                "let mut __lp_ssr_{slot_idx} = kelva::SsrContext::new(0, {views_module}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "let mut __lp_ctx_{slot_idx} = kelva::PageContext::new(&mut __lp_ssr_{slot_idx}, {headers_var}.clone(), {uri_var}.clone(), __actor_hash);"
            ));
        }
        let res_names: Vec<String> = loaders
            .iter()
            .map(|(_, slot_idx)| format!("__lp_res_{slot_idx}"))
            .collect();
        w.line_fmt(format_args!(
            "let ({}) = tokio::join!(",
            res_names.join(", ")
        ));
        w.indent();
        for &(loader, slot_idx) in &loaders {
            w.line_fmt(format_args!(
                "Routes::{loader}(handlers.as_ref(), &mut __lp_ctx_{slot_idx}),"
            ));
        }
        w.dedent();
        w.line(");");
        for &(_, slot_idx) in &loaders {
            w.block_suffix(
                &format!("let __lp_{slot_idx} = match __lp_res_{slot_idx}"),
                ";",
                |w| {
                    w.line("Ok(__lp) => __lp,");
                    w.block("Err(__err) =>", emit_layout_err);
                },
            );
        }
        return;
    }

    for &(loader, slot_idx) in &loaders {
        w.block_suffix(&format!("let __lp_res_{slot_idx} ="), ";", |w| {
            w.line_fmt(format_args!(
                "let mut __page_ctx = kelva::PageContext::new(&mut ctx, {headers_var}.clone(), {uri_var}.clone(), __actor_hash);"
            ));
            w.line_fmt(format_args!(
                "Routes::{loader}(handlers.as_ref(), &mut __page_ctx).await"
            ));
        });
        w.block_suffix(
            &format!("let __lp_{slot_idx} = match __lp_res_{slot_idx}"),
            ";",
            |w| {
                w.line("Ok(__lp) => __lp,");
                w.block("Err(__err) =>", emit_layout_err);
            },
        );
    }
}

fn emit_inline_html_error(
    w: &mut CodeWriter,
    ctx_var: &str,
    tx_var: &str,
    close_body: bool,
    async_slot_id: Option<u16>,
) {
    let open = format!("<div {}=\"1\">", wire::ATTR_ERROR);
    w.line_fmt(format_args!("{ctx_var}.write_raw(b{open:?});"));
    w.line_fmt(format_args!(
        "{ctx_var}.write_escaped(__err.public_message());"
    ));
    let closing = if close_body {
        "</div></body></html>"
    } else {
        "</div>"
    };
    w.line_fmt(format_args!("{ctx_var}.write_raw(b{closing:?});"));
    if let Some(slot_id) = async_slot_id {
        w.line_fmt(format_args!(
            "let _ = {tx_var}.send({ctx_var}.take_async_delta_html({slot_id})).await;"
        ));
    } else {
        w.line_fmt(format_args!(
            "let _ = {tx_var}.send({ctx_var}.take_html_bytes()).await;"
        ));
    }
}

fn emit_await_async_handles(w: &mut CodeWriter) {
    w.block("for __handle in __async_handles", |w| {
        w.line("let _ = __handle.await;");
    });
}

fn emit_close_html_and_flush(w: &mut CodeWriter) {
    w.line("ctx.write_raw(b\"</body></html>\");");
    w.line("let _ = tx.send(ctx.take_html_bytes()).await;");
}

fn format_str_slice_literal(items: &[&str]) -> String {
    if items.is_empty() {
        return "&[]".to_owned();
    }
    let inner: Vec<String> = items.iter().map(|s| format!("{s:?}")).collect();
    format!("&[{}]", inner.join(", "))
}

fn opt_str_literal(value: Option<&str>) -> String {
    match value {
        Some(s) => format!("Some({s:?})"),
        None => "None".to_owned(),
    }
}

fn is_static_route_path(path: &str) -> bool {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    trimmed
        .split('/')
        .all(|seg| !seg.starts_with(':') && !seg.starts_with('*'))
}
