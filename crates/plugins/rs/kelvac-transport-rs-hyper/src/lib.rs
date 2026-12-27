mod emit;
mod plan;
mod routes;
mod rpc;

use kelvac_ir::{PluginError, PluginResponse, TransportEmitContext, TransportPlugin};

pub(crate) const ALLOWED_TRANSPORT_OPTIONS: &[&str] = &[
    "file_name",
    "views_module",
    "asset_base",
    "chunk_base",
    "loader_src",
    "stylesheet_href",
    "nav_src",
    "prefetch",
    "prefetch_src",
    "secure_cookie",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct HyperTransportPlugin;

impl TransportPlugin for HyperTransportPlugin {
    fn name(&self) -> &'static str {
        "rs-hyper"
    }

    fn emit(&self, ctx: &TransportEmitContext) -> Result<PluginResponse, PluginError> {
        emit::emit_hyper_transport(ctx)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kelvac_ir::{
        AssetManifestSummary, IrAsyncTask, IrCacheScope, IrComponent, IrExpr, IrFlushPolicy,
        IrHeadMode, IrRoute, IrRouteCache, IrRouteParam, IrRpcEndpoint, IrStructField,
        IrStructSchema, IrTupleSchema, IrType, PluginOptions, SsrInstr, SsrIrModule,
        TransportEmitContext, TypeId,
    };
    use kelvac_rs_common::{
        ActionLocalTypeDef, ActionSourceMeta, ActionTypeSpec, CyclicFields, RUST_VIEW_ABI_VERSION,
        RustNameTable, RustViewAbi,
    };

    use super::*;

    #[test]
    fn emit_transport_covers_streaming_async_args_layout_params_cache_and_rpc() {
        let mut layouts = Vec::new();
        let mut components = Vec::new();
        for idx in 0..18u32 {
            let props_ty = match idx {
                0 => IrType::Struct(2),
                2 => IrType::Tuple(10),
                _ => IrType::Struct(1),
            };
            components.push(IrComponent {
                name: format!("Layout{idx}"),
                schema_id: if idx == 0 { 2 } else { 1 },
                props_type: props_ty,
                locals: Vec::new(),
                body: if idx == 1 {
                    vec![SsrInstr::RenderAsyncBoundary {
                        slot_id: 0,
                        fallback_body: Vec::new(),
                        task_id: 0,
                        input_args: Vec::new(),
                    }]
                } else {
                    Vec::new()
                },
                has_slot: true,
                named_slots: Vec::new(),
                prop_sig_fields: Vec::new(),
                handler_props: Vec::new(),
            });
            layouts.push(idx);
        }

        let page_comp_idx = components.len() as u32;
        components.push(IrComponent {
            name: "ItemPage".to_owned(),
            schema_id: 3,
            props_type: IrType::Struct(3),
            locals: Vec::new(),
            body: vec![SsrInstr::RenderAsyncBoundary {
                slot_id: 1,
                fallback_body: Vec::new(),
                task_id: 1,
                input_args: vec![("itemId".to_owned(), IrExpr::ConstStr("42".to_owned()))],
            }],
            has_slot: false,
            named_slots: Vec::new(),
            prop_sig_fields: Vec::new(),
            handler_props: Vec::new(),
        });

        let slot_comp_idx = components.len() as u32;
        components.push(IrComponent {
            name: "DetailSlot".to_owned(),
            schema_id: 4,
            props_type: IrType::Struct(4),
            locals: Vec::new(),
            body: Vec::new(),
            has_slot: false,
            named_slots: Vec::new(),
            prop_sig_fields: Vec::new(),
            handler_props: Vec::new(),
        });

        let mut layout_params = vec![Vec::new(); 18];
        layout_params[0] = vec![IrRouteParam {
            name: "orgId".to_owned(),
            catch_all: false,
        }];

        let mut layout_async_by_depth = vec![Vec::new(); 18];
        layout_async_by_depth[1] = vec![0];

        let ir = SsrIrModule {
            module_id: 1,
            build_hash: 0x1122_3344,
            type_pool: vec![IrType::I32, IrType::Utf8Str],
            structs: vec![
                IrStructSchema {
                    schema_id: 1,
                    name: "EmptyProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 2,
                    name: "OrgLayoutProps".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "orgName".to_owned(),
                            ty: IrType::Utf8Str,
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "pair".to_owned(),
                            ty: IrType::Tuple(10),
                            byte_offset: 8,
                        },
                    ],
                },
                IrStructSchema {
                    schema_id: 3,
                    name: "ItemPageProps".to_owned(),
                    byte_size: 8,
                    align: 8,
                    fields: vec![IrStructField {
                        name: "title".to_owned(),
                        ty: IrType::Utf8Str,
                        byte_offset: 0,
                    }],
                },
                IrStructSchema {
                    schema_id: 4,
                    name: "DetailSlotProps".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "itemId".to_owned(),
                            ty: IrType::Utf8Str,
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "loadedBody".to_owned(),
                            ty: IrType::Utf8Str,
                            byte_offset: 8,
                        },
                    ],
                },
                IrStructSchema {
                    schema_id: 5,
                    name: "DetailSlotArgs".to_owned(),
                    byte_size: 8,
                    align: 8,
                    fields: vec![IrStructField {
                        name: "itemId".to_owned(),
                        ty: IrType::Utf8Str,
                        byte_offset: 0,
                    }],
                },
                IrStructSchema {
                    schema_id: 6,
                    name: "DetailSlotLoadedProps".to_owned(),
                    byte_size: 8,
                    align: 8,
                    fields: vec![IrStructField {
                        name: "loadedBody".to_owned(),
                        ty: IrType::Utf8Str,
                        byte_offset: 0,
                    }],
                },
                IrStructSchema {
                    schema_id: 7,
                    name: "SecureInput".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "token".to_owned(),
                            ty: IrType::ServerHandle {
                                schema_id: 42,
                                stateless: true,
                            },
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "count".to_owned(),
                            ty: IrType::I32,
                            byte_offset: 8,
                        },
                    ],
                },
            ],
            enums: Vec::new(),
            tuples: vec![IrTupleSchema {
                schema_id: 10,
                elements: vec![TypeId(0), TypeId(1)],
            }],
            unions: Vec::new(),
            components,
            functions: Vec::new(),
            routes: vec![IrRoute {
                path: "/orgs/:orgId/items/:itemId".to_owned(),
                component_idx: page_comp_idx,
                params: vec![
                    IrRouteParam {
                        name: "orgId".to_owned(),
                        catch_all: false,
                    },
                    IrRouteParam {
                        name: "itemId".to_owned(),
                        catch_all: false,
                    },
                ],
                flush_policy: IrFlushPolicy::AfterGuard,
                head: IrHeadMode::None,
                layout_head: None,
                layout_indices: layouts,
                layout_params,
                events: vec!["click".to_owned()],
                page_events: vec!["click".to_owned()],
                layout_events: Vec::new(),
                stylesheets: Vec::new(),
                page_async_task_ids: vec![1],
                layout_async_task_ids: vec![0],
                layout_async_task_ids_by_depth: layout_async_by_depth,
                cache: Some(IrRouteCache {
                    max_age: Some(60),
                    s_max_age: None,
                    stale_while_revalidate: Some(300),
                    client_ttl: Some(30),
                    scope: Some(IrCacheScope::Public),
                }),
                not_found: false,
            }],
            rpcs: vec![
                IrRpcEndpoint {
                    rpc_id: 101,
                    name: "mutate_secure".to_owned(),
                    source_file: "src/main.rs".to_owned(),
                    source_symbol: Some("crate::mutate_secure".to_owned()),
                    params: vec![("input".to_owned(), IrType::Struct(7))],
                    ret_ty: IrType::Unit,
                },
                IrRpcEndpoint {
                    rpc_id: 102,
                    name: "submit_form".to_owned(),
                    source_file: "src/main.rs".to_owned(),
                    source_symbol: Some("crate::submit_form".to_owned()),
                    params: vec![
                        ("title".to_owned(), IrType::Utf8Str),
                        ("qty".to_owned(), IrType::I32),
                    ],
                    ret_ty: IrType::Unit,
                },
            ],
            async_tasks: vec![
                IrAsyncTask {
                    task_id: 0,
                    slot_id: 0,
                    name: "NavSlot".to_owned(),
                    component_idx: slot_comp_idx,
                    props_type: IrType::Struct(4),
                    input_props_type: None,
                    loaded_props_type: None,
                    events: Vec::new(),
                },
                IrAsyncTask {
                    task_id: 1,
                    slot_id: 1,
                    name: "DetailSlot".to_owned(),
                    component_idx: slot_comp_idx,
                    props_type: IrType::Struct(4),
                    input_props_type: Some(IrType::Struct(5)),
                    loaded_props_type: Some(IrType::Struct(6)),
                    events: Vec::new(),
                },
            ],
        };

        let mut local_types = BTreeMap::new();
        local_types.insert(
            "crate::SecureInput".to_owned(),
            ActionLocalTypeDef::Struct {
                rust_path: "crate::SecureInput".to_owned(),
                fields: vec![
                    ("token".to_owned(), ActionTypeSpec::Handle),
                    (
                        "count".to_owned(),
                        ActionTypeSpec::IntNarrow("u16".to_owned()),
                    ),
                ],
            },
        );
        let mut rpc_actions = BTreeMap::new();
        rpc_actions.insert(
            101,
            ActionSourceMeta {
                kind: "fn".to_owned(),
                path: "crate::mutate_secure".to_owned(),
                is_async: true,
                ctx: Some("req_mut".to_owned()),
                ctx_index: Some(0),
                returns_result: true,
                params: vec!["val".to_owned()],
                param_specs: vec![ActionTypeSpec::LocalType("crate::SecureInput".to_owned())],
                ret_spec: Some(ActionTypeSpec::Identity),
                local_types,
            },
        );
        rpc_actions.insert(
            102,
            ActionSourceMeta {
                kind: "fn".to_owned(),
                path: "crate::submit_form".to_owned(),
                is_async: false,
                ctx: None,
                ctx_index: None,
                returns_result: false,
                params: vec!["val".to_owned(), "val".to_owned()],
                param_specs: vec![
                    ActionTypeSpec::Identity,
                    ActionTypeSpec::IntNarrow("u8".to_owned()),
                ],
                ret_spec: Some(ActionTypeSpec::Identity),
                local_types: BTreeMap::new(),
            },
        );

        let abi = RustViewAbi {
            abi_version: RUST_VIEW_ABI_VERSION,
            file_name: "views.gen.rs".to_owned(),
            props_module: "props".to_owned(),
            names: RustNameTable::new(&ir),
            cyclic_fields: CyclicFields::default(),
            rpc_actions,
        };

        let resp = HyperTransportPlugin
            .emit(&TransportEmitContext {
                project_root: String::new(),
                ir: std::sync::Arc::new(ir),
                assets: AssetManifestSummary::default(),
                view_abi: Some(abi.to_value().unwrap()),
                options: PluginOptions::new(),
            })
            .unwrap();
        assert!(
            resp.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            resp.diagnostics
        );

        let code = &resp.files[0].content;
        // Phase 1.2: panic isolation, lifted frame ID (18 layouts + 1 = 19), tuple dev-json
        assert!(code.contains("kelva::transport::catch_unwind_future(async move"));
        assert!(code.contains("19u16.saturating_add(1)"));
        assert!(code.contains("{\\\"Tuple\\\":["));

        // Phase 3.2 & 3.3: form POST dispatch + revalidation stream prepending
        assert!(code.contains("kelva::transport::is_urlencoded_form_rpc(req.headers())"));
        assert!(code.contains("kelva::transport::dispatch_form_rpc("));
        assert!(code.contains("kelva::RpcMutationEffect::Revalidate"));
        assert!(code.contains("kelva::transport::REVALIDATED_RESPONSE_HEADER"));
        assert!(code.contains(".prepend_bytes(__rpc_chunk)"));

        // Phase 4.1, 4.2, 4.3: parameterized async task vs 1-arg async task, layout params, stream layout async, dev async_slot_props
        assert!(code.contains("pub struct Layout0Params"));
        assert!(code.contains("fn layout_layout0(\n        &self,\n        params: Layout0Params,\n        ctx: &mut kelva::PageContext<'_>,"));
        assert!(code.contains("fn nav_slot(\n        &self,\n        ctx: &mut kelva::PageContext<'_>,\n    ) -> impl std::future::Future<Output = kelva::Result<super::views::props::DetailSlotProps>>"));
        assert!(code.contains("fn detail_slot(\n        &self,\n        args: super::views::props::DetailSlotArgs,\n        ctx: &mut kelva::PageContext<'_>,\n    ) -> impl std::future::Future<Output = kelva::Result<super::views::props::DetailSlotLoadedProps>>"));
        assert!(code.contains("if swap_depth <= 1"));
        assert!(code.contains("async_slot_props"));
        assert!(code.contains("set_params_arc("));

        // Phase 5.1: RouteMeta cache_control and cache_ttl_secs
        assert!(
            code.contains(
                "cache_control: Some(\"public, max-age=60, stale-while-revalidate=300\"),"
            )
        );
        assert!(code.contains("cache_ttl_secs: Some(30u32),"));

        // Phase 6.4: handle-owning RpcIn struct, range-checked narrow ints, Unit return
        assert!(code.contains("pub struct SecureInputRpcIn"));
        assert!(code.contains("pub token: kelva::kbp::ServerHandle<()>"));
        assert!(code.contains("u16::try_from("));
        assert!(code.contains("u8::try_from("));
    }

    #[test]
    fn emit_transport_handles_unit_only_struct_reserved_rpc_params_and_cyclic_merge_boxing() {
        let ir = SsrIrModule {
            module_id: 1,
            build_hash: 0x5566_7788,
            type_pool: vec![IrType::Struct(1)],
            structs: vec![
                IrStructSchema {
                    schema_id: 1,
                    name: "Node".to_owned(),
                    byte_size: 8,
                    align: 8,
                    fields: vec![IrStructField {
                        name: "id".to_owned(),
                        ty: IrType::Utf8Str,
                        byte_offset: 0,
                    }],
                },
                IrStructSchema {
                    schema_id: 2,
                    name: "UnitFields".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: vec![IrStructField {
                        name: "marker".to_owned(),
                        ty: IrType::Unit,
                        byte_offset: 0,
                    }],
                },
                IrStructSchema {
                    schema_id: 3,
                    name: "TaskFullProps".to_owned(),
                    byte_size: 32,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "a_box".to_owned(),
                            ty: IrType::Struct(1),
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "a_opt_box".to_owned(),
                            ty: IrType::Option(TypeId(0)),
                            byte_offset: 8,
                        },
                        IrStructField {
                            name: "l_unbox".to_owned(),
                            ty: IrType::Struct(1),
                            byte_offset: 16,
                        },
                        IrStructField {
                            name: "l_opt_unbox".to_owned(),
                            ty: IrType::Option(TypeId(0)),
                            byte_offset: 24,
                        },
                    ],
                },
                IrStructSchema {
                    schema_id: 4,
                    name: "TaskArgs".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "a_box".to_owned(),
                            ty: IrType::Struct(1),
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "a_opt_box".to_owned(),
                            ty: IrType::Option(TypeId(0)),
                            byte_offset: 8,
                        },
                    ],
                },
                IrStructSchema {
                    schema_id: 5,
                    name: "TaskLoaded".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "l_unbox".to_owned(),
                            ty: IrType::Struct(1),
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "l_opt_unbox".to_owned(),
                            ty: IrType::Option(TypeId(0)),
                            byte_offset: 8,
                        },
                    ],
                },
                IrStructSchema {
                    schema_id: 6,
                    name: "EmptyPageProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
            ],
            enums: Vec::new(),
            tuples: Vec::new(),
            unions: Vec::new(),
            components: vec![
                IrComponent {
                    name: "Page".to_owned(),
                    schema_id: 6,
                    props_type: IrType::Struct(6),
                    locals: Vec::new(),
                    body: vec![SsrInstr::RenderAsyncBoundary {
                        slot_id: 0,
                        fallback_body: Vec::new(),
                        task_id: 0,
                        input_args: Vec::new(),
                    }],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
                IrComponent {
                    name: "Slot".to_owned(),
                    schema_id: 3,
                    props_type: IrType::Struct(3),
                    locals: Vec::new(),
                    body: Vec::new(),
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
            ],
            functions: Vec::new(),
            routes: vec![IrRoute {
                path: "/".to_owned(),
                component_idx: 0,
                params: Vec::new(),
                flush_policy: IrFlushPolicy::AfterGuard,
                head: IrHeadMode::None,
                layout_head: None,
                layout_indices: Vec::new(),
                layout_params: Vec::new(),
                events: Vec::new(),
                page_events: Vec::new(),
                layout_events: Vec::new(),
                stylesheets: Vec::new(),
                page_async_task_ids: vec![0],
                layout_async_task_ids: Vec::new(),
                layout_async_task_ids_by_depth: Vec::new(),
                cache: None,
                not_found: false,
            }],
            rpcs: vec![IrRpcEndpoint {
                rpc_id: 201,
                name: "shadow_test".to_owned(),
                source_file: "src/main.rs".to_owned(),
                source_symbol: Some("crate::shadow_test".to_owned()),
                params: vec![
                    ("rpc".to_owned(), IrType::Utf8Str),
                    ("handlers".to_owned(), IrType::I32),
                    ("unit_s".to_owned(), IrType::Struct(2)),
                ],
                ret_ty: IrType::Unit,
            }],
            async_tasks: vec![IrAsyncTask {
                task_id: 0,
                slot_id: 0,
                name: "Slot".to_owned(),
                component_idx: 1,
                props_type: IrType::Struct(3),
                input_props_type: Some(IrType::Struct(4)),
                loaded_props_type: Some(IrType::Struct(5)),
                events: Vec::new(),
            }],
        };

        let abi = RustViewAbi {
            abi_version: RUST_VIEW_ABI_VERSION,
            file_name: "views.gen.rs".to_owned(),
            props_module: "props".to_owned(),
            names: RustNameTable::new(&ir),
            cyclic_fields: CyclicFields {
                struct_fields: vec![(3, 0), (3, 1), (5, 0), (5, 1)],
                ..CyclicFields::default()
            },
            rpc_actions: BTreeMap::new(),
        };

        let resp = HyperTransportPlugin
            .emit(&TransportEmitContext {
                project_root: String::new(),
                ir: std::sync::Arc::new(ir),
                assets: AssetManifestSummary::default(),
                view_abi: Some(abi.to_value().unwrap()),
                options: PluginOptions::new(),
            })
            .unwrap();
        assert!(
            resp.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            resp.diagnostics
        );

        let code = &resp.files[0].content;
        // 1. Unit-only struct emits field initializer instead of `Ok(UnitFields {})` and skips read_slice.
        assert!(code.contains("fn decode_unit_fields_rpc("));
        assert!(code.contains("marker: (),"));
        assert!(!code.contains("rpc.read_slice(base_off, 0)"));

        // 2. Parameters named `rpc` and `handlers` are renamed and do not shadow locals.
        assert!(!code.contains("let rpc = rpc."));
        assert!(!code.contains("let handlers = rpc."));
        assert!(code.contains("let rpc_0 = "));
        assert!(code.contains("let handlers_1 = "));

        // 5. Cyclic boxing mismatches in async task prop merge wrap and unbox appropriately.
        assert!(code.contains("a_box: Box::new(__slot_args.a_box),"));
        assert!(code.contains("a_opt_box: __slot_args.a_opt_box.map(Box::new),"));
        assert!(code.contains("l_unbox: *__loaded_props.l_unbox,"));
        assert!(code.contains("l_opt_unbox: __loaded_props.l_opt_unbox.map(|__v| *__v),"));
    }
}
