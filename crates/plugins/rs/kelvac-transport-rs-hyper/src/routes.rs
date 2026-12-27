use std::collections::HashSet;
use std::fmt::Write as _;

use kelvac_ir::{IrFlushPolicy, IrStaticHead, IrType, wire};
use kelvac_rs_common::{CodeWriter, emit_dev_json_val};

use crate::emit::HyperTransportEmitter;
use crate::plan::{AsyncTaskPlan, ModulePlans, RouteLayoutStep, RoutePlan, RpcPlan};

impl HyperTransportEmitter<'_> {
    pub(crate) fn emit_route_param_structs(w: &mut CodeWriter, plans: &ModulePlans<'_>) {
        let all_params = plans
            .regular_routes
            .iter()
            .chain(plans.not_found_routes.iter())
            .filter_map(|p| p.params.as_ref())
            .chain(
                plans
                    .layout_loaders
                    .iter()
                    .filter_map(|l| l.params.as_ref()),
            );
        for params in all_params {
            w.line("#[derive(Debug, Clone, PartialEq, Eq)]");
            w.block(&format!("pub struct {}", params.struct_name), |w| {
                for (field_ident, _) in &params.fields {
                    w.line_fmt(format_args!("pub {field_ident}: String,"));
                }
            });
            w.blank();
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
                if let Some(params) = &layout.params {
                    w.line_fmt(format_args!("params: {},", params.struct_name));
                }
                w.line("ctx: &mut kelva::PageContext<'_>,");
                w.dedent();
                w.line_fmt(format_args!(
                    ") -> impl std::future::Future<Output = kelva::Result<{}>> + Send;",
                    layout.props_ty
                ));
            }

            for task in &plans.async_tasks {
                let ret_props_ty = task.loaded_props_ty.as_deref().unwrap_or(&task.props_ty);
                w.line_fmt(format_args!("fn {}(", task.method_name));
                w.indent();
                w.line("&self,");
                if let Some(args_ty) = &task.input_args_ty {
                    w.line_fmt(format_args!("args: {args_ty},"));
                }
                w.line("ctx: &mut kelva::PageContext<'_>,");
                w.dedent();
                w.line_fmt(format_args!(
                    ") -> impl std::future::Future<Output = kelva::Result<{ret_props_ty}>> + Send;"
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
                    let rust_ty = self.rpc_input_type(*pty);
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
                let (lt, self_arg, ctx_ty, ret_sig) = if meta.is_async {
                    (
                        "<'a>",
                        "&'a self,",
                        "__req_ctx: &'a mut kelva::RequestContext,",
                        ") -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError>> + Send + 'a>>;",
                    )
                } else {
                    (
                        "",
                        "&self,",
                        "__req_ctx: &mut kelva::RequestContext,",
                        ") -> Result<kelva::kbp::KbpBuilder, kelva::transport::RpcDispatchError>;",
                    )
                };
                w.line_fmt(format_args!("fn __action_{action_idx}{lt}("));
                w.indent();
                w.line(self_arg);
                for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
                    let rust_ty = self.rpc_input_type(*pty);
                    w.line_fmt(format_args!("{pname}: {rust_ty},"));
                }
                w.line(ctx_ty);
                w.dedent();
                w.line(ret_sig);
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

        let rpc_branch = if plans.rpc_plans.is_empty() {
            "return kelva::transport::status_response(kelva::http::StatusCode::NOT_FOUND);"
        } else {
            "return dispatch_kelva_rpc(req, handlers, handle_codec, assets).await;"
        };
        w.lines(&format!(
            "pub async fn router_dispatch<App: {app_bound}>(\n    req: kelva::http::Request<kelva_hyper::Incoming>,\n    handlers: std::sync::Arc<App>,\n    handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,\n) -> kelva::http::Response<kelva::transport::SsrStreamBody> {{\n    router_dispatch_with_assets(req, handlers, handle_codec, default_asset_config()).await\n}}\n\n#[allow(unexpected_cfgs)]\npub async fn router_dispatch_with_assets<App: {app_bound}>(\n    req: kelva::http::Request<kelva_hyper::Incoming>,\n    handlers: std::sync::Arc<App>,\n    handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,\n    assets: &kelva::AssetConfig,\n) -> kelva::http::Response<kelva::transport::SsrStreamBody> {{\n    if req.method() == kelva::http::Method::POST && req.uri().path() == {:?} {{\n        {rpc_branch}\n    }}\n\n    if req.method() != kelva::http::Method::GET && req.method() != kelva::http::Method::HEAD {{\n        return kelva::transport::status_text_response(\n            kelva::http::StatusCode::METHOD_NOT_ALLOWED,\n            \"Method Not Allowed\",\n        );\n    }}\n\n    let (parts, _body) = req.into_parts();\n    let is_head = parts.method == kelva::http::Method::HEAD;\n    dispatch_route_inner(is_head, parts.uri, parts.headers, handlers, handle_codec, assets).await\n}}\n",
            wire::RPC_PATH
        ));

        w.lines(
            r"#[allow(unexpected_cfgs)]
async fn dispatch_route_inner<App: Routes>(
    is_head: bool,
    uri: kelva::http::Uri,
    headers: kelva::http::HeaderMap,
    handlers: std::sync::Arc<App>,
    handle_codec: std::sync::Arc<kelva::kbp::HandleCodec>,
    assets: &kelva::AssetConfig,",
        );
        w.block(
            ") -> kelva::http::Response<kelva::transport::SsrStreamBody>",
            |w| {
                w.lines("let _ = is_head;\nlet is_stream = kelva::transport::is_stream_request(&headers);\n");

                let (static_routes, dynamic_routes): (Vec<_>, Vec<_>) = plans
                    .regular_routes
                    .iter()
                    .partition(|plan| plan.params.is_none() && is_static_route_path(&plan.route.path));

                if !static_routes.is_empty() {
                    w.block("match uri.path().trim_matches('/')", |w| {
                        for plan in &static_routes {
                            let trimmed = plan.route.path.trim_matches('/');
                            w.block(&format!("{trimmed:?} =>"), |w| {
                                emit_layout_param_bindings(w, plan);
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
                            emit_route_params_arc_binding(w, params);
                        }
                        emit_layout_param_bindings(w, plan);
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
                                emit_route_params_arc_binding(w, params);
                            }
                            emit_layout_param_bindings(w, plan);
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

                w.lines(
                    r"#[allow(clippy::all, clippy::pedantic, unused_variables, unused_mut, unused_qualifications, dead_code)]
impl ::kelva_hyper::KelvaService for $app {
    fn default_asset_base(&self) -> &'static str {
        transport::DEFAULT_ASSET_BASE
    }

    fn handle(
        self: ::std::sync::Arc<Self>,
        req: ::kelva::http::Request<::kelva_hyper::Incoming>,
        runtime: ::std::sync::Arc<::kelva_hyper::ServerRuntime>,
    ) -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::kelva::http::Response<::kelva::transport::SsrStreamBody>> + ::std::marker::Send>> {
        ::std::boxed::Box::pin(async move {
            transport::router_dispatch_with_assets(
                req,
                self,
                ::std::sync::Arc::clone(&runtime.handle_codec),
                &runtime.assets,
            ).await
        })
    }
}",
                );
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
                "transport::__props",
                "transport::",
                true,
            );
        };

        let (lt, self_arg, ctx_ty, ret_sig) = if meta.is_async {
            (
                "<'a>",
                "&'a self,",
                "__req_ctx: &'a mut ::kelva::RequestContext,",
                ") -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::core::result::Result<::kelva::kbp::KbpBuilder, ::kelva::transport::RpcDispatchError>> + ::std::marker::Send + 'a>>",
            )
        } else {
            (
                "",
                "&self,",
                "__req_ctx: &mut ::kelva::RequestContext,",
                ") -> ::core::result::Result<::kelva::kbp::KbpBuilder, ::kelva::transport::RpcDispatchError>",
            )
        };
        w.line_fmt(format_args!("fn __action_{action_idx}{lt}("));
        w.indent();
        w.line(self_arg);
        for ((_, pty), pname) in plan.rpc.params.iter().zip(plan.param_names.iter()) {
            let rust_ty = self.bind_app_rpc_input_type(*pty);
            w.line_fmt(format_args!("{pname}: {rust_ty},"));
        }
        w.line(ctx_ty);
        w.dedent();
        w.block(ret_sig, |w| {
            if meta.is_async {
                w.block_suffix("::std::boxed::Box::pin(async move", ")", emit_body);
            } else {
                emit_body(w);
            }
        });
    }

    pub(crate) fn emit_document_head_helper(&self, w: &mut CodeWriter) {
        w.lines(
            r"#[allow(clippy::too_many_arguments)]
fn write_document_head(
    ctx: &mut kelva::ssr::SsrContext,
    default_title: &str,
    default_description: Option<&str>,
    head: Option<&kelva::DocumentHead>,
    assets: &kelva::AssetConfig,
    route_path: &str,
    build_hash: u32,
    events: &str,
) {
    kelva::transport::write_document_head(
        ctx,
        default_title,
        default_description,
        head,
        &kelva::transport::DocumentAssets {",
        );
        w.indent();
        w.indent();
        w.indent();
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
        w.lines("build_hash,\nevents,\nroute_path: Some(route_path),\npreloads: &[],");
        w.dedent();
        w.line("},");
        w.dedent();
        w.line(");");
        w.dedent();
        w.line("}");
        w.blank();
    }

    fn emit_dev_props_branch(
        &self,
        w: &mut CodeWriter,
        plan: &RoutePlan<'_>,
        async_tasks: &[AsyncTaskPlan<'_>],
    ) {
        let views = &self.views_module;
        let has_any_async =
            !plan.page_async_tasks.is_empty() || !plan.layout_async_tasks.is_empty();

        w.line("#[cfg(any(debug_assertions, feature = \"dev-json\"))]");
        if !has_any_async {
            w.block("if kelva::transport::is_dev_props_request(&headers)", |w| {
                if plan.params.is_some() {
                    w.line(
                        "let __dev_params_arc = std::sync::Arc::clone(&__route_params_arc);",
                    );
                }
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
                    if plan.params.is_some() {
                        w.line("page_ctx.set_params_arc(__dev_params_arc);");
                    }
                    emit_eager_route_and_layouts_load(w, plan, "handlers", true, &self.views_module);
                });
                self.emit_dev_layout_props_closure(w, plan);
                w.dedent();
                w.line(").await;");
            });
            return;
        }

        w.block("if kelva::transport::is_dev_props_request(&headers)", |w| {
            self.emit_dev_props_with_async_slots(w, plan, async_tasks);
        });
    }

    fn emit_dev_layout_props_closure(&self, w: &mut CodeWriter, plan: &RoutePlan<'_>) {
        if plan.layouts.is_empty() {
            w.line("|_, _, _| {},");
            return;
        }
        w.block_suffix("|__dev_lps, __dev_handles, __json|", ",", |w| {
            if plan.loaded_layout_count == 0 {
                w.line("let _ = (__dev_lps, __dev_handles);");
            }
            self.emit_dev_layout_props_body(w, plan);
        });
    }

    fn emit_dev_layout_props_body(&self, w: &mut CodeWriter, plan: &RoutePlan<'_>) {
        for (l_idx, step) in plan.layouts.iter().enumerate() {
            if l_idx > 0 {
                w.line("__json.push(',');");
            }
            if let Some(slot_idx) = step.loader_slot_idx {
                w.block(
                    &format!("if let Some(__lp_ref) = __dev_lps.{slot_idx}.as_ref()"),
                    |w| {
                        self.emit_dev_props_val_write(w, step.props_ir_ty, "__lp_ref", 0);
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
    }

    fn emit_dev_props_with_async_slots(
        &self,
        w: &mut CodeWriter,
        plan: &RoutePlan<'_>,
        async_tasks: &[AsyncTaskPlan<'_>],
    ) {
        let views = &self.views_module;
        let root_tasks: Vec<usize> = plan
            .page_async_tasks
            .iter()
            .chain(plan.layout_async_tasks.iter())
            .copied()
            .collect();
        let all_tasks = collect_all_reachable_task_indices(&root_tasks, async_tasks);

        w.line_fmt(format_args!(
            "let mut __dev_ctx = kelva::ssr::SsrContext::with_handles(0, {views}::BUILD_HASH, std::sync::Arc::clone(&handle_codec), client.actor_hash);"
        ));
        w.line("let __dev_req_headers = headers.clone();");
        w.line("let __dev_req_uri = uri.clone();");
        w.block_suffix(
            "let (__dev_loaded, mut __extra_headers) =",
            ";",
            |w| {
                w.line(
                    "let mut __page_ctx_owned = kelva::PageContext::new(&mut __dev_ctx, headers, uri, client.actor_hash);",
                );
                if plan.params.is_some() {
                    w.line(
                        "__page_ctx_owned.set_params_arc(std::sync::Arc::clone(&__route_params_arc));",
                    );
                }
                w.block_suffix(
                    "let __res: kelva::Result<_> = (async",
                    ").await;",
                    |w| {
                        w.line("let page_ctx = &mut __page_ctx_owned;");
                        emit_eager_route_and_layouts_load(
                            w,
                            plan,
                            "handlers",
                            true,
                            &self.views_module,
                        );
                    },
                );
                w.line("(__res, __page_ctx_owned.take_response_headers())");
            },
        );

        w.block("match __dev_loaded", |w| {
            w.line(
                "Err(__err) => return kelva::transport::route_error_response(&__err, client.set_cookie, __extra_headers),",
            );
            w.block(
                "Ok(kelva::RouteOutput::Redirect { status, location, headers: __redir_headers }) =>",
                |w| {
                    w.line(
                        "kelva::transport::apply_extra_headers(&mut __extra_headers, __redir_headers);",
                    );
                    w.line(
                        "return kelva::transport::redirect_response(status, &location, client.set_cookie, __extra_headers);",
                    );
                },
            );
            w.block(
                "Ok(kelva::RouteOutput::Render { props: (__dev_props, __dev_lps), head: __dev_head, status: __dev_status_opt, headers: __render_headers }) =>",
                |w| {
                    w.line(
                        "kelva::transport::apply_extra_headers(&mut __extra_headers, __render_headers);",
                    );
                    if plan.loaded_layout_count == 0 {
                        w.line("let _ = &__dev_lps;");
                    }
                    let any_root_parameterized = root_tasks
                        .iter()
                        .any(|&t_idx| async_tasks[t_idx].input_args_sid.is_some());
                    if any_root_parameterized {
                        self.emit_clear_async_task_queues(w, &root_tasks, async_tasks);
                        w.block("", |w| {
                            w.line_fmt(format_args!(
                                "let mut __probe_ctx = kelva::ssr::SsrContext::with_handles(0, {views}::BUILD_HASH, std::sync::Arc::clone(&handle_codec), client.actor_hash);"
                            ));
                            for step in &plan.layouts {
                                if let Some(slot_idx) = step.loader_slot_idx {
                                    w.line_fmt(format_args!(
                                        "let Some(__lp_{slot_idx}) = __dev_lps.{slot_idx}.as_ref() else {{ unreachable!() }};"
                                    ));
                                }
                            }
                            self.emit_nested_layout_render(
                                w,
                                "&mut __probe_ctx",
                                "&__dev_props",
                                false,
                                0,
                                plan,
                            );
                        });
                        self.emit_take_async_task_queues(w, &root_tasks, async_tasks);
                    }

                    for &t_idx in &all_tasks {
                        let tp = &async_tasks[t_idx];
                        let sid = tp.task.slot_id;
                        w.line_fmt(format_args!(
                            "let mut __dev_async_slot_{sid}: Option<{}> = None;",
                            tp.props_ty
                        ));
                    }

                    let params_var = plan.params.is_some().then_some("__route_params_arc");
                    for &t_idx in &root_tasks {
                        self.emit_dev_eval_async_task(
                            w,
                            async_tasks,
                            t_idx,
                            params_var,
                            &mut HashSet::new(),
                        );
                    }

                    w.block("let __head_html = if is_stream", |w| {
                        w.line("String::new()");
                    });
                    w.block_suffix("else", ";", |w| {
                        w.line_fmt(format_args!(
                            "let mut __head_ctx = kelva::ssr::SsrContext::new(0, {views}::BUILD_HASH);"
                        ));
                        w.line_fmt(format_args!(
                            "write_document_head(&mut __head_ctx, {:?}, {}, __dev_head.as_ref(), assets, {:?}, {views}::BUILD_HASH, {:?});",
                            plan.default_title,
                            opt_str_literal(plan.default_description.as_deref()),
                            plan.route.path,
                            plan.route_events_csv
                        ));
                        w.line("String::from_utf8(__head_ctx.html_buf).unwrap_or_default()");
                    });

                    w.line_fmt(format_args!(
                        "let __dev_title = __dev_head.as_ref().and_then(|h| h.title.as_deref()).or_else(|| assets.default_head().and_then(|h| h.title.as_deref())).unwrap_or({:?});",
                        plan.default_title
                    ));
                    let default_status: u16 = if plan.route.not_found { 404 } else { 200 };
                    w.line_fmt(format_args!(
                        "let __dev_status: u16 = __dev_status_opt.map_or({default_status}, |s| s.as_u16());"
                    ));
                    w.line("let __dev_kbp = __dev_ctx.kbp.into_bytes();");
                    w.line("let __dev_handles_vec = kelva::kbp::extract_kbp_handles(&__dev_kbp);");
                    w.line("let __dev_handles = __dev_handles_vec.as_slice();");

                    w.line("let mut __json_buf = String::with_capacity(512);");
                    w.line("let __json = &mut __json_buf;");
                    w.line("__json.push_str(\"{\\\"protocol_version\\\":1,\\\"route_path\\\":\");");
                    w.line_fmt(format_args!(
                        "kelva::ssr::dev_json::write_dev_json_str(__json, {:?});",
                        plan.route.path
                    ));
                    w.line("__json.push_str(\",\\\"title\\\":\");");
                    w.line("kelva::ssr::dev_json::write_dev_json_str(__json, __dev_title);");
                    w.line("__json.push_str(\",\\\"head_html\\\":\");");
                    w.line("kelva::ssr::dev_json::write_dev_json_str(__json, &__head_html);");
                    let default_desc = opt_str_literal(plan.default_description.as_deref());
                    w.line_fmt(format_args!(
                        "let __dev_head_hv = if is_stream {{ __dev_head.as_ref().and_then(|h| h.to_head_header_value(__dev_title, {default_desc})).or_else(|| assets.default_head().and_then(|h| h.to_head_header_value(__dev_title, {default_desc}))).or_else(|| kelva::build_head_header_value(__dev_title, {default_desc}, &[])) }} else {{ None }};"
                    ));
                    w.block(
                        "if let Some(__hv) = __dev_head_hv.as_ref().and_then(|v| v.to_str().ok())",
                        |w| {
                            w.line("__json.push_str(\",\\\"head_header\\\":\");");
                            w.line(
                                "kelva::ssr::dev_json::write_dev_json_str(__json, __hv);",
                            );
                        },
                    );
                    w.line_fmt(format_args!(
                        "{{ use std::fmt::Write as _; let _ = write!(__json, \",\\\"build_hash\\\":{{}},\\\"status\\\":{{}}\", {views}::BUILD_HASH, __dev_status); }}"
                    ));
                    if let Some(lh) = &plan.layout_header_key {
                        w.line("__json.push_str(\",\\\"layout_header\\\":\");");
                        w.line_fmt(format_args!(
                            "kelva::ssr::dev_json::write_dev_json_str(__json, {lh:?});"
                        ));
                    }
                    w.line("__json.push_str(\",\\\"props\\\":\");");
                    self.emit_dev_props_val_write(
                        w,
                        self.ir.components[plan.route.component_idx as usize].props_type,
                        "&__dev_props",
                        0,
                    );
                    w.line("__json.push_str(\",\\\"layout_props\\\":[\");");
                    self.emit_dev_layout_props_body(w, plan);
                    w.line("__json.push_str(\"],\\\"async_slot_props\\\":{\");");
                    w.line("let mut __first_async_slot = true;");
                    for &t_idx in &all_tasks {
                        let tp = &async_tasks[t_idx];
                        let sid = tp.task.slot_id;
                        w.block(
                            &format!("if let Some(ref __slot_val) = __dev_async_slot_{sid}"),
                            |w| {
                                w.line(
                                    "if !__first_async_slot { __json.push(','); } __first_async_slot = false;",
                                );
                                w.line_fmt(format_args!(
                                    "__json.push_str({:?});",
                                    format!("\"{sid}\":")
                                ));
                                self.emit_dev_props_val_write(
                                    w,
                                    tp.task.props_type,
                                    "__slot_val",
                                    0,
                                );
                            },
                        );
                    }
                    w.line("__json.push_str(\"}}\");");
                    w.line(
                        "return kelva::transport::dev_props_json_response(__json_buf, client.set_cookie, __extra_headers);",
                    );
                },
            );
        });
    }

    fn emit_dev_eval_async_task(
        &self,
        w: &mut CodeWriter,
        async_tasks: &[AsyncTaskPlan<'_>],
        task_idx: usize,
        params_var: Option<&str>,
        active_tasks: &mut HashSet<usize>,
    ) {
        if !active_tasks.insert(task_idx) {
            return;
        }
        let tp = &async_tasks[task_idx];
        let views = &self.views_module;
        let tid = tp.task.task_id;
        let sid = tp.task.slot_id;
        let method = &tp.method_name;
        let comp_snake = &tp.comp_snake;

        let mut emit_body = |w: &mut CodeWriter| {
            w.block_suffix("let __task_res =", ";", |w| {
                w.line(
                    "let mut __slot_pctx = kelva::PageContext::new(&mut __dev_ctx, __dev_req_headers.clone(), __dev_req_uri.clone(), client.actor_hash);",
                );
                if let Some(pvar) = params_var {
                    w.line_fmt(format_args!(
                        "__slot_pctx.set_params_arc(std::sync::Arc::clone(&{pvar}));"
                    ));
                }
                if tp.input_args_sid.is_some() {
                    w.line_fmt(format_args!(
                        "Routes::{method}(handlers.as_ref(), __slot_args.clone(), &mut __slot_pctx).await"
                    ));
                } else {
                    w.line_fmt(format_args!(
                        "Routes::{method}(handlers.as_ref(), &mut __slot_pctx).await"
                    ));
                }
            });
            w.block("if let Ok(__loaded_props) = __task_res", |w| {
                self.emit_merge_async_task_props(w, tp, "__slot_args", "__loaded_props");
                let has_param_children = tp
                    .child_async_tasks
                    .iter()
                    .any(|&c_idx| !active_tasks.contains(&c_idx) && async_tasks[c_idx].input_args_sid.is_some());
                if has_param_children {
                    self.emit_clear_async_task_queues(w, &tp.child_async_tasks, async_tasks);
                    w.block("", |w| {
                        w.line_fmt(format_args!(
                            "let mut __child_probe = kelva::ssr::SsrContext::with_handles(0, {views}::BUILD_HASH, std::sync::Arc::clone(&handle_codec), client.actor_hash);"
                        ));
                        if tp.comp_has_slot {
                            w.line_fmt(format_args!(
                                "{views}::render_{comp_snake}(&mut __child_probe, &__task_props, |_| {{}});"
                            ));
                        } else {
                            w.line_fmt(format_args!(
                                "{views}::render_{comp_snake}(&mut __child_probe, &__task_props);"
                            ));
                        }
                    });
                    self.emit_take_async_task_queues(w, &tp.child_async_tasks, async_tasks);
                }
                w.line_fmt(format_args!("__dev_async_slot_{sid} = Some(__task_props);"));
                for &c_idx in &tp.child_async_tasks {
                    self.emit_dev_eval_async_task(w, async_tasks, c_idx, params_var, active_tasks);
                }
            });
        };

        if tp.input_args_sid.is_some() {
            w.block(
                &format!("if let Some(__slot_args) = __async_args_{tid}"),
                &mut emit_body,
            );
        } else {
            w.block("", &mut emit_body);
        }

        active_tasks.remove(&task_idx);
    }

    fn emit_dev_props_val_write(
        &self,
        w: &mut CodeWriter,
        ty: IrType,
        val_ref: &str,
        depth: usize,
    ) {
        emit_dev_json_val(
            w,
            self.ir,
            &self.names,
            ty,
            val_ref,
            "__dev_handles",
            "__json",
            false,
            depth,
        );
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
        self.emit_dev_props_branch(w, plan, async_tasks);

        let views = &self.views_module;
        let total_async_tasks = plan.page_async_tasks.len() + plan.layout_async_tasks.len();
        let has_any_async = total_async_tasks > 0;
        let channel_cap = 8 + total_async_tasks;
        let base_frame: u16 = u16::try_from(plan.layouts.len().saturating_add(1))
            .unwrap_or(16)
            .max(16);
        let root_tasks: Vec<usize> = plan
            .page_async_tasks
            .iter()
            .chain(plan.layout_async_tasks.iter())
            .copied()
            .collect();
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
        let cache_control_str = plan
            .route
            .cache
            .as_ref()
            .and_then(kelvac_ir::IrRouteCache::format_cache_control);
        let cache_control_lit = opt_str_literal(cache_control_str.as_deref());
        let cache_ttl_lit = match plan.route.cache.as_ref().and_then(|c| c.client_ttl) {
            Some(ttl) => format!("Some({ttl}u32)"),
            None => "None".to_owned(),
        };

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
                w.line_fmt(format_args!("cache_control: {cache_control_lit},"));
                w.line_fmt(format_args!("cache_ttl_secs: {cache_ttl_lit},"));
                w.line_fmt(format_args!("uses_handles: {},", plan.uses_handles));
            });
        };

        match (plan.route.flush_policy, has_any_async, plan.dynamic_head) {
            (IrFlushPolicy::AfterGuard, false, _) => {
                if plan.params.is_some() {
                    w.line("let __load_params_arc = std::sync::Arc::clone(&__route_params_arc);");
                }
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
                    if plan.params.is_some() {
                        w.line("page_ctx.set_params_arc(__load_params_arc);");
                    }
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
            (IrFlushPolicy::AfterGuard, true, _) | (IrFlushPolicy::ImmediateHead, _, true) => {
                let flush_head_first =
                    matches!(plan.route.flush_policy, IrFlushPolicy::ImmediateHead);
                if has_any_async {
                    w.lines(
                        "let __actor_hash = client.actor_hash;\nlet __load_handlers = std::sync::Arc::clone(&handlers);\nlet __task_headers = headers.clone();\nlet __task_uri = uri.clone();\nlet __task_codec = std::sync::Arc::clone(&handle_codec);",
                    );
                }
                if plan.params.is_some() {
                    w.line("let __load_params_arc = std::sync::Arc::clone(&__route_params_arc);");
                    if has_any_async {
                        w.line(
                            "let __task_params_arc = std::sync::Arc::clone(&__route_params_arc);",
                        );
                    }
                }
                let load_handlers = if has_any_async {
                    "__load_handlers"
                } else {
                    "handlers"
                };
                let task_params_var =
                    (plan.params.is_some() && has_any_async).then_some("__task_params_arc");
                w.line("return kelva::transport::run_after_guard_streaming_route(");
                w.indent();
                emit_route_meta(w, "None");
                w.lines("headers,\nuri,\nis_stream,\nclient,\nhandle_codec,");
                w.line(&head_closure);
                w.block_suffix("async move |page_ctx|", ",", |w| {
                    if plan.params.is_some() {
                        w.line("page_ctx.set_params_arc(__load_params_arc);");
                    }
                    emit_eager_route_and_layouts_load(w, plan, load_handlers, false, views);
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
                        if flush_head_first {
                            w.block("if !is_stream", |w| {
                                w.line(
                                    "if tx.send(ctx.take_html_bytes()).await.is_err() { return; }",
                                );
                            });
                        }
                        self.emit_clear_async_task_queues(w, &root_tasks, async_tasks);
                        self.emit_depth_aware_render(w, "&mut ctx", "&props", false, plan);
                        self.emit_take_async_task_queues(w, &root_tasks, async_tasks);
                        self.emit_post_render_flush_and_async(
                            w,
                            plan,
                            async_tasks,
                            base_frame,
                            "__task_headers",
                            "__task_uri",
                            "__task_codec",
                            task_params_var,
                        );
                    },
                );
                w.dedent();
                w.line(").await;");
            }
            (IrFlushPolicy::ImmediateHead, _, false) => {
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
                let params_var = plan.params.is_some().then_some("__route_params_arc");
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
                        if plan.params.is_some() {
                            w.line(
                                "__page_ctx.set_params_arc(std::sync::Arc::clone(&__route_params_arc));",
                            );
                        }
                        w.block(
                            "let __res =",
                            |w| {
                                w.line_fmt(format_args!(
                                    "Routes::{method_name}(handlers.as_ref(), {route_call_args}).await"
                                ));
                            },
                        );
                        w.line(
                            "if !__page_ctx.take_response_headers().is_empty() { eprintln!(\"warning: response headers ignored on ImmediateHead route because HTTP headers already flushed\"); }",
                        );
                        w.line("__res");
                    });
                    w.block("match __loaded_res", |w| {
                        w.block("Ok(props) =>", |w| {
                            w.line("let swap_depth: usize = 0;");
                            w.line("let _ = swap_depth;");
                            w.block("if is_stream", |w| {
                                if plan.layouts.is_empty() {
                                    self.emit_clear_async_task_queues(w, &root_tasks, async_tasks);
                                    self.emit_leaf_render_call(w, "&mut ctx", "&props", plan);
                                } else {
                                    emit_streaming_layout_loaders(
                                        w,
                                        plan,
                                        0,
                                        "headers",
                                        "uri",
                                        views,
                                        true,
                                        params_var,
                                        None,
                                    );
                                    self.emit_clear_async_task_queues(w, &root_tasks, async_tasks);
                                    self.emit_nested_layout_render(
                                        w, "&mut ctx", "&props", true, 0, plan,
                                    );
                                }
                            });
                            w.block("else", |w| {
                                emit_streaming_layout_loaders(
                                    w,
                                    plan,
                                    0,
                                    "headers",
                                    "uri",
                                    views,
                                    false,
                                    params_var,
                                    None,
                                );
                                self.emit_clear_async_task_queues(w, &root_tasks, async_tasks);
                                self.emit_nested_layout_render(
                                    w, "&mut ctx", "&props", true, 0, plan,
                                );
                            });
                            self.emit_take_async_task_queues(w, &root_tasks, async_tasks);
                            self.emit_post_render_flush_and_async(
                                w,
                                plan,
                                async_tasks,
                                base_frame,
                                "headers",
                                "uri",
                                "handle_codec",
                                params_var,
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

    fn emit_clear_async_task_queues(
        &self,
        w: &mut CodeWriter,
        task_indices: &[usize],
        async_tasks: &[AsyncTaskPlan<'_>],
    ) {
        let views = &self.views_module;
        let mut seen = HashSet::new();
        for &t_idx in task_indices {
            if seen.insert(t_idx) && async_tasks[t_idx].input_args_sid.is_some() {
                let tid = async_tasks[t_idx].task.task_id;
                w.line_fmt(format_args!("{views}::__clear_async_args_{tid}();"));
            }
        }
    }

    fn emit_take_async_task_queues(
        &self,
        w: &mut CodeWriter,
        task_indices: &[usize],
        async_tasks: &[AsyncTaskPlan<'_>],
    ) {
        let views = &self.views_module;
        let mut seen = HashSet::new();
        for &t_idx in task_indices {
            if seen.insert(t_idx) && async_tasks[t_idx].input_args_sid.is_some() {
                let tid = async_tasks[t_idx].task.task_id;
                w.line_fmt(format_args!(
                    "let __async_args_{tid} = {views}::__take_async_args_{tid}();"
                ));
            }
        }
    }

    fn emit_merge_async_task_props(
        &self,
        w: &mut CodeWriter,
        task_plan: &AsyncTaskPlan<'_>,
        args_var: &str,
        loaded_var: &str,
    ) {
        let (Some(args_sid), Some(loaded_sid), Some(full_sid)) = (
            task_plan.input_args_sid,
            task_plan.loaded_props_sid,
            task_plan.full_props_sid,
        ) else {
            w.line_fmt(format_args!("let __task_props = {loaded_var};"));
            return;
        };

        let (Some(full_schema), Some(args_schema), Some(loaded_schema)) = (
            self.structs_by_id.get(&full_sid),
            self.structs_by_id.get(&args_sid),
            self.structs_by_id.get(&loaded_sid),
        ) else {
            w.line_fmt(format_args!("let __task_props = {loaded_var};"));
            return;
        };

        let full_fnames = &self.names.struct_fields[&full_sid];
        let args_fnames = &self.names.struct_fields[&args_sid];
        let loaded_fnames = &self.names.struct_fields[&loaded_sid];
        let props_ty = &task_plan.props_ty;

        if full_schema.fields.is_empty() {
            w.line_fmt(format_args!("let _ = (&{args_var}, &{loaded_var});"));
            w.line_fmt(format_args!("let __task_props = {props_ty} {{}};"));
            return;
        }

        let uses_args = full_schema
            .fields
            .iter()
            .any(|f| args_schema.fields.iter().any(|af| af.name == f.name));
        let uses_loaded = full_schema.fields.iter().any(|f| {
            !args_schema.fields.iter().any(|af| af.name == f.name)
                && loaded_schema.fields.iter().any(|lf| lf.name == f.name)
        });
        if !uses_args {
            w.line_fmt(format_args!("let _ = &{args_var};"));
        }
        if !uses_loaded {
            w.line_fmt(format_args!("let _ = &{loaded_var};"));
        }

        w.block_suffix(&format!("let __task_props = {props_ty}"), ";", |w| {
            for (f_idx, field) in full_schema.fields.iter().enumerate() {
                let fname = &full_fnames[f_idx];
                let dst_boxed = self.cyclic_struct_fields.contains(&(full_sid, f_idx));
                let is_opt = matches!(field.ty, IrType::Option(_));
                if let Some(a_idx) = args_schema
                    .fields
                    .iter()
                    .position(|af| af.name == field.name)
                {
                    let a_fname = &args_fnames[a_idx];
                    let src_boxed = self.cyclic_struct_fields.contains(&(args_sid, a_idx));
                    let expr = adapt_cyclic_box(
                        &format!("{args_var}.{a_fname}"),
                        src_boxed,
                        dst_boxed,
                        is_opt,
                    );
                    w.line_fmt(format_args!("{fname}: {expr},"));
                } else if let Some(l_idx) = loaded_schema
                    .fields
                    .iter()
                    .position(|lf| lf.name == field.name)
                {
                    let l_fname = &loaded_fnames[l_idx];
                    let src_boxed = self.cyclic_struct_fields.contains(&(loaded_sid, l_idx));
                    let expr = adapt_cyclic_box(
                        &format!("{loaded_var}.{l_fname}"),
                        src_boxed,
                        dst_boxed,
                        is_opt,
                    );
                    w.line_fmt(format_args!("{fname}: {expr},"));
                }
            }
        });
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

    #[allow(clippy::too_many_arguments)]
    fn emit_post_render_flush_and_async(
        &self,
        w: &mut CodeWriter,
        plan: &RoutePlan<'_>,
        async_tasks: &[AsyncTaskPlan<'_>],
        base_frame: u16,
        headers_var: &str,
        uri_var: &str,
        codec_var: &str,
        params_var: Option<&str>,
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

        let max_layout_async_depth = plan
            .layout_async_tasks_by_depth
            .iter()
            .enumerate()
            .rev()
            .find_map(|(d, tasks)| (!tasks.is_empty()).then_some(d));

        let spawn_task = |w: &mut CodeWriter, task_idx: usize, supports_stream: bool| {
            self.emit_spawn_async_task(
                w,
                async_tasks,
                task_idx,
                base_frame,
                supports_stream,
                "tx",
                "handlers",
                headers_var,
                uri_var,
                codec_var,
                params_var,
                &mut HashSet::new(),
            );
        };

        w.block("if is_stream", |w| {
            if !has_page_async {
                if let Some(max_d) = max_layout_async_depth {
                    w.block(&format!("if swap_depth > {max_d}"), |w| {
                        w.line("let _ = tx.send(ctx.take_stream_chunks(true)).await;");
                        w.line("return;");
                    });
                } else {
                    w.line("let _ = tx.send(ctx.take_stream_chunks(true)).await;");
                    w.line("return;");
                }
            }
            w.line("let _ = tx.send(ctx.take_stream_chunks(false)).await;");
            w.line("let mut __async_handles = Vec::new();");
            for &task_idx in &plan.page_async_tasks {
                spawn_task(w, task_idx, true);
            }
            for (depth, depth_tasks) in plan.layout_async_tasks_by_depth.iter().enumerate() {
                if depth_tasks.is_empty() {
                    continue;
                }
                w.block(&format!("if swap_depth <= {depth}"), |w| {
                    for &task_idx in depth_tasks {
                        spawn_task(w, task_idx, true);
                    }
                });
            }
            emit_await_async_handles(w);
            w.line("let _ = tx.send(kelva::ssr::encode_stream_end()).await;");
        });

        w.block("else", |w| {
            w.line("ctx.write_kbp_script_tag();");
            w.line("let _ = tx.send(ctx.take_html_bytes()).await;");
            w.line("let mut __async_handles = Vec::new();");
            for &task_idx in plan
                .page_async_tasks
                .iter()
                .chain(plan.layout_async_tasks.iter())
            {
                spawn_task(w, task_idx, false);
            }
            emit_await_async_handles(w);
            emit_close_html_and_flush(w);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_spawn_async_task(
        &self,
        w: &mut CodeWriter,
        async_tasks: &[AsyncTaskPlan<'_>],
        task_idx: usize,
        base_frame: u16,
        supports_stream: bool,
        tx_var: &str,
        handlers_var: &str,
        headers_var: &str,
        uri_var: &str,
        codec_var: &str,
        params_var: Option<&str>,
        active_tasks: &mut HashSet<usize>,
    ) {
        if !active_tasks.insert(task_idx) {
            return;
        }
        let task_plan = &async_tasks[task_idx];
        let views = &self.views_module;
        let tid = task_plan.task.task_id;
        let slot_id = task_plan.task.slot_id;
        let method = &task_plan.method_name;
        let comp_snake = &task_plan.comp_snake;
        let has_children = task_plan
            .child_async_tasks
            .iter()
            .any(|id| !active_tasks.contains(id));

        let mut emit_spawn_body = |w: &mut CodeWriter, has_slot_args: bool| {
            w.line_fmt(format_args!("let __tx = {tx_var}.clone();"));
            w.line_fmt(format_args!(
                "let __handlers = std::sync::Arc::clone(&{handlers_var});"
            ));
            w.line_fmt(format_args!(
                "let __codec = std::sync::Arc::clone(&{codec_var});"
            ));
            w.line_fmt(format_args!("let __headers = {headers_var}.clone();"));
            w.line_fmt(format_args!("let __uri = {uri_var}.clone();"));
            if let Some(pvar) = params_var {
                w.line_fmt(format_args!(
                    "let __params = std::sync::Arc::clone(&{pvar});"
                ));
            }
            w.block_suffix("__async_handles.push(tokio::spawn(async move", "));", |w| {
                w.line("let __err_tx = __tx.clone();");
                w.block_suffix(
                    "let __unwind_res = kelva::transport::catch_unwind_future(async move",
                    ").await;",
                    |w| {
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
                            "let mut delta_ctx = kelva::ssr::SsrContext::with_handles({base_frame}u16.saturating_add({slot_id}), {views}::BUILD_HASH, {codec_arg}, __actor_hash);"
                        ));
                        w.block_suffix("let __task_res =", ";", |w| {
                            w.line_fmt(format_args!(
                                "let mut __page_ctx = kelva::PageContext::new(&mut delta_ctx, {headers_arg}, {uri_arg}, __actor_hash);"
                            ));
                            if params_var.is_some() {
                                if has_children {
                                    w.line(
                                        "__page_ctx.set_params_arc(std::sync::Arc::clone(&__params));",
                                    );
                                } else {
                                    w.line("__page_ctx.set_params_arc(__params);");
                                }
                            }
                            if has_slot_args {
                                w.line_fmt(format_args!(
                                    "Routes::{method}(__handlers.as_ref(), __slot_args.clone(), &mut __page_ctx).await"
                                ));
                            } else {
                                w.line_fmt(format_args!(
                                    "Routes::{method}(__handlers.as_ref(), &mut __page_ctx).await"
                                ));
                            }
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
                            w.block("Ok(__loaded_props) =>", |w| {
                                if has_slot_args {
                                    self.emit_merge_async_task_props(
                                        w,
                                        task_plan,
                                        "__slot_args",
                                        "__loaded_props",
                                    );
                                } else {
                                    w.line("let __task_props = __loaded_props;");
                                }
                                if has_children {
                                    self.emit_clear_async_task_queues(
                                        w,
                                        &task_plan.child_async_tasks,
                                        async_tasks,
                                    );
                                }
                                if task_plan.comp_has_slot {
                                    w.line_fmt(format_args!(
                                        "{views}::render_{comp_snake}(&mut delta_ctx, &__task_props, |_| {{}});"
                                    ));
                                } else {
                                    w.line_fmt(format_args!(
                                        "{views}::render_{comp_snake}(&mut delta_ctx, &__task_props);"
                                    ));
                                }
                                if has_children {
                                    self.emit_take_async_task_queues(
                                        w,
                                        &task_plan.child_async_tasks,
                                        async_tasks,
                                    );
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
                                    let child_params_var = params_var.map(|_| "__params");
                                    w.line("let mut __async_handles = Vec::new();");
                                    for &child_idx in &task_plan.child_async_tasks {
                                        self.emit_spawn_async_task(
                                            w,
                                            async_tasks,
                                            child_idx,
                                            base_frame,
                                            supports_stream,
                                            "__tx",
                                            "__handlers",
                                            "__headers",
                                            "__uri",
                                            "__codec",
                                            child_params_var,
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
                                emit_stream_or_html(
                                    w,
                                    supports_stream,
                                    |w| {
                                        w.line_fmt(format_args!(
                                            "let _ = __tx.send(kelva::ssr::encode_boundary_error({slot_id}, __err.public_message())).await;"
                                        ));
                                    },
                                    |w| {
                                        emit_inline_html_error(
                                            w,
                                            "delta_ctx",
                                            "__tx",
                                            false,
                                            Some(slot_id),
                                        );
                                    },
                                );
                            });
                        });
                    },
                );
                w.block("if __unwind_res.is_err()", |w| {
                    w.line_fmt(format_args!(
                        "eprintln!(\"Async slot {slot_id} task panicked\");"
                    ));
                    let panic_html = format!(
                        "<template data-kv-replace=\"{slot_id}\"><div {}=\"1\">Internal Server Error</div></template>",
                        wire::ATTR_ERROR
                    );
                    emit_stream_or_html(
                        w,
                        supports_stream,
                        |w| {
                            w.line_fmt(format_args!(
                                "let _ = __err_tx.send(kelva::ssr::encode_boundary_error({slot_id}, \"Internal Server Error\")).await;"
                            ));
                        },
                        |w| {
                            w.line_fmt(format_args!(
                                "let _ = __err_tx.send({panic_html:?}.into()).await;"
                            ));
                        },
                    );
                });
            });
        };

        if task_plan.input_args_sid.is_some() {
            w.block(
                &format!("if let Some(__slot_args) = __async_args_{tid}.clone()"),
                |w| {
                    emit_spawn_body(w, true);
                },
            );
        } else {
            w.block("", |w| {
                emit_spawn_body(w, false);
            });
        }

        active_tasks.remove(&task_idx);
    }
}

fn emit_route_params_arc_binding(w: &mut CodeWriter, params: &crate::plan::RouteParamsPlan) {
    let entries: Vec<String> = params
        .fields
        .iter()
        .map(|(field_ident, raw_key)| format!("({raw_key:?}, params.{field_ident}.clone())"))
        .collect();
    w.line_fmt(format_args!(
        "let __route_params_arc: std::sync::Arc<[(&'static str, String)]> = std::sync::Arc::from(vec![{}]);",
        entries.join(", ")
    ));
}

fn emit_layout_param_bindings(w: &mut CodeWriter, plan: &RoutePlan<'_>) {
    for step in &plan.layouts {
        if let (Some(slot_idx), Some((struct_name, fields))) =
            (step.loader_slot_idx, &step.layout_params)
        {
            w.block_suffix(
                &format!("let __lparams_{slot_idx} = {struct_name}"),
                ";",
                |w| {
                    for (lp_field, route_field) in fields {
                        if route_field.is_empty() {
                            w.line_fmt(format_args!("{lp_field}: String::new(),"));
                        } else {
                            w.line_fmt(format_args!("{lp_field}: params.{route_field}.clone(),"));
                        }
                    }
                },
            );
        }
    }
}

fn format_layout_loader_args(step: &RouteLayoutStep, slot_idx: usize, ctx_arg: &str) -> String {
    if step.layout_params.is_some() {
        format!("__lparams_{slot_idx}.clone(), {ctx_arg}")
    } else {
        ctx_arg.to_owned()
    }
}

fn visit_reachable_tasks(
    idx: usize,
    async_tasks: &[AsyncTaskPlan<'_>],
    seen: &mut HashSet<usize>,
    out: &mut Vec<usize>,
) {
    if !seen.insert(idx) {
        return;
    }
    out.push(idx);
    for &child in &async_tasks[idx].child_async_tasks {
        visit_reachable_tasks(child, async_tasks, seen, out);
    }
}

fn collect_all_reachable_task_indices(
    roots: &[usize],
    async_tasks: &[AsyncTaskPlan<'_>],
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &root in roots {
        visit_reachable_tasks(root, async_tasks, &mut seen, &mut out);
    }
    out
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
    w.line("let __params_arc = page_ctx.params_arc();");

    let mut layout_entries = Vec::with_capacity(plan.loaded_layout_count);
    for (depth, step) in plan.layouts.iter().enumerate() {
        if let (Some(loader), Some(slot_idx)) = (&step.loader_method, step.loader_slot_idx) {
            w.line_fmt(format_args!(
                "let mut __lp_ssr_{slot_idx} = kelva::SsrContext::new(0, {views_module}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "let mut __lp_ctx_{slot_idx} = kelva::PageContext::new(&mut __lp_ssr_{slot_idx}, __req_headers.clone(), __req_uri.clone(), __actor_hash).with_swap_depth(__swap_depth).with_params_arc(std::sync::Arc::clone(&__params_arc));"
            ));
            layout_entries.push((depth, loader.as_str(), slot_idx, step));
        }
    }

    let res_names: Vec<String> = layout_entries
        .iter()
        .map(|(_, _, slot_idx, _)| format!("__lp_res_{slot_idx}"))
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
    for &(depth, loader, slot_idx, step) in &layout_entries {
        let lp_args =
            format_layout_loader_args(step, slot_idx, &format!("&mut __lp_ctx_{slot_idx}"));
        w.line_fmt(format_args!(
            "async {{ if !is_stream || __swap_depth <= {depth} {{ Routes::{loader}({handlers_var}.as_ref(), {lp_args}).await.map(Some) }} else {{ Ok(None) }} }},"
        ));
    }
    w.dedent();
    w.line(");");

    for &(_, _, slot_idx, _) in &layout_entries {
        w.line_fmt(format_args!(
            "kelva::transport::apply_extra_headers(page_ctx.response_headers_mut(), __lp_ctx_{slot_idx}.take_response_headers());"
        ));
    }

    let lp_vars: Vec<String> = layout_entries
        .iter()
        .map(|(_, _, slot_idx, _)| format!("__lp_{slot_idx}"))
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
                    for &(_, _, slot_idx, _) in &layout_entries {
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
        for &(_, _, slot_idx, _) in &layout_entries {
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
            let lp_args = format_layout_loader_args(step, slot_idx, "page_ctx");
            w.block(
                &format!("let __lp_{slot_idx} = if !is_stream || page_ctx.swap_depth() <= {depth}"),
                |w| {
                    w.line_fmt(format_args!(
                        "Some(Routes::{loader}({handlers_var}.as_ref(), {lp_args}).await?)"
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

#[allow(clippy::too_many_arguments)]
fn emit_streaming_layout_loaders(
    w: &mut CodeWriter,
    plan: &RoutePlan<'_>,
    start_depth: usize,
    headers_var: &str,
    uri_var: &str,
    views_module: &str,
    is_stream_error: bool,
    params_var: Option<&str>,
    extra_headers_var: Option<&str>,
) {
    let loaders: Vec<(&RouteLayoutStep, &str, usize)> = plan
        .layouts
        .get(start_depth..)
        .unwrap_or(&[])
        .iter()
        .filter_map(|step| {
            let (loader, slot_idx) = step.loader_method.as_deref().zip(step.loader_slot_idx)?;
            Some((step, loader, slot_idx))
        })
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

    let emit_headers_check = |w: &mut CodeWriter, ctx_var: &str| {
        if let Some(hvar) = extra_headers_var {
            w.line_fmt(format_args!(
                "kelva::transport::apply_extra_headers({hvar}, {ctx_var}.take_response_headers());"
            ));
        } else {
            w.line_fmt(format_args!(
                "if !{ctx_var}.take_response_headers().is_empty() {{ eprintln!(\"warning: layout response headers ignored on ImmediateHead route because HTTP headers already flushed\"); }}"
            ));
        }
    };
    let emit_lp_unwrap = |w: &mut CodeWriter, slot_idx: usize| {
        w.block_suffix(
            &format!("let __lp_{slot_idx} = match __lp_res_{slot_idx}"),
            ";",
            |w| {
                w.line("Ok(__lp) => __lp,");
                w.block("Err(__err) =>", emit_layout_err);
            },
        );
    };

    if !plan.uses_handles && loaders.len() > 1 {
        for &(_, _, slot_idx) in &loaders {
            w.line_fmt(format_args!(
                "let mut __lp_ssr_{slot_idx} = kelva::SsrContext::new(0, {views_module}::BUILD_HASH);"
            ));
            w.line_fmt(format_args!(
                "let mut __lp_ctx_{slot_idx} = kelva::PageContext::new(&mut __lp_ssr_{slot_idx}, {headers_var}.clone(), {uri_var}.clone(), __actor_hash);"
            ));
            if let Some(pvar) = params_var {
                w.line_fmt(format_args!(
                    "__lp_ctx_{slot_idx}.set_params_arc(std::sync::Arc::clone(&{pvar}));"
                ));
            }
        }
        let res_names: Vec<String> = loaders
            .iter()
            .map(|(_, _, slot_idx)| format!("__lp_res_{slot_idx}"))
            .collect();
        w.line_fmt(format_args!(
            "let ({}) = tokio::join!(",
            res_names.join(", ")
        ));
        w.indent();
        for &(step, loader, slot_idx) in &loaders {
            let lp_args =
                format_layout_loader_args(step, slot_idx, &format!("&mut __lp_ctx_{slot_idx}"));
            w.line_fmt(format_args!(
                "Routes::{loader}(handlers.as_ref(), {lp_args}),"
            ));
        }
        w.dedent();
        w.line(");");
        for &(_, _, slot_idx) in &loaders {
            emit_headers_check(w, &format!("__lp_ctx_{slot_idx}"));
            emit_lp_unwrap(w, slot_idx);
        }
        return;
    }

    for &(step, loader, slot_idx) in &loaders {
        let lp_args = format_layout_loader_args(step, slot_idx, "&mut __page_ctx");
        w.block_suffix(&format!("let __lp_res_{slot_idx} ="), ";", |w| {
            w.line_fmt(format_args!(
                "let mut __page_ctx = kelva::PageContext::new(&mut ctx, {headers_var}.clone(), {uri_var}.clone(), __actor_hash);"
            ));
            if let Some(pvar) = params_var {
                w.line_fmt(format_args!(
                    "__page_ctx.set_params_arc(std::sync::Arc::clone(&{pvar}));"
                ));
            }
            w.line_fmt(format_args!(
                "let __res = Routes::{loader}(handlers.as_ref(), {lp_args}).await;"
            ));
            emit_headers_check(w, "__page_ctx");
            w.line("__res");
        });
        emit_lp_unwrap(w, slot_idx);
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

fn emit_stream_or_html(
    w: &mut CodeWriter,
    supports_stream: bool,
    on_stream: impl FnOnce(&mut CodeWriter),
    on_html: impl FnOnce(&mut CodeWriter),
) {
    if supports_stream {
        w.block("if is_stream", on_stream);
        w.block("else", on_html);
    } else {
        on_html(w);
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

fn adapt_cyclic_box(expr: &str, src_boxed: bool, dst_boxed: bool, is_opt: bool) -> String {
    match (src_boxed, dst_boxed) {
        (false, true) if is_opt => format!("{expr}.map(Box::new)"),
        (false, true) => format!("Box::new({expr})"),
        (true, false) if is_opt => format!("{expr}.map(|__v| *__v)"),
        (true, false) => format!("*{expr}"),
        _ => expr.to_owned(),
    }
}
