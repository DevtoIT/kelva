pub mod dev_protocol;
pub mod ir;
pub mod layout;
pub mod manifest;
pub mod opt;
pub mod plugin;
pub mod route_sort;
pub mod wire;

pub use dev_protocol::{DEV_PROTOCOL_VERSION, DevPropsPayload, IrValue};
pub use ir::{
    AttrBindKind, BinOpKind, BuiltinOp, IrAsyncTask, IrBindTarget, IrCacheScope, IrComponent,
    IrEnumSchema, IrEnumVariant, IrExpr, IrFlushPolicy, IrFunction, IrHandlerProp, IrHeadMode,
    IrParam, IrPureStmt, IrRoute, IrRouteCache, IrRouteParam, IrRpcEndpoint, IrStaticHead,
    IrStructField, IrStructSchema, IrTupleSchema, IrType, IrUnionSchema, LocalId, NodeSlotId,
    PureFnId, ReachableTypes, ScopeSlotId, SigSlotId, SsrInstr, SsrIrModule, TextRunSlotId,
    TextSegLen, TypeId, UnaryOpKind, escape_html_bytes, try_utf16_code_units, utf16_code_units,
    write_escaped_html,
};
pub use layout::{align_up, field_layout, layout_struct_fields};
pub use manifest::{
    ClientChunkEntry, ClientChunkKind, ClientRefBinding, ClientRouteEntry, ClientSplitManifest,
    MANIFEST_PROTOCOL_VERSION, MAX_ENUM_VARIANTS, ManifestEnumSchema, ManifestEnumVariant,
    ManifestFieldType, ManifestImport, ManifestModuleDecl, ManifestStoreBinding,
    ManifestStructField, ManifestStructSchema,
};
pub use opt::{
    coalesce_static_bytes, elide_escapes, eliminate_dead_scopes_and_nodes, optimize_module,
    prune_dead_components, prune_dead_structs,
};
pub use plugin::{
    AssetManifestSummary, DiagnosticLevel, DiscoverContext, DiscoverOutput, GeneratedFile,
    PLUGIN_PROTOCOL_VERSION, PathValidationError, PluginDiagnostic, PluginEnvelope, PluginError,
    PluginKind, PluginOptions, PluginResponse, TransportEmitContext, TransportPlugin,
    ViewEmitContext, ViewEmitOutput, ViewPlugin, run_transport_cli, run_view_cli,
    validate_discover_output_paths, validate_generated_file_paths, validate_output_path,
    validate_response_paths, validate_view_output_paths,
};
pub use route_sort::{compare_not_found_specificity, compare_route_specificity, route_segments};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn route_cache_formats_directives_and_hashes() {
        let public_cache = IrRouteCache {
            max_age: Some(60),
            s_max_age: Some(300),
            stale_while_revalidate: Some(120),
            client_ttl: Some(30),
            scope: Some(IrCacheScope::Public),
        };
        assert_eq!(
            public_cache.format_cache_control().as_deref(),
            Some("public, max-age=60, s-maxage=300, stale-while-revalidate=120")
        );

        let no_store = IrRouteCache {
            max_age: Some(60),
            s_max_age: None,
            stale_while_revalidate: None,
            client_ttl: None,
            scope: Some(IrCacheScope::NoStore),
        };
        assert_eq!(no_store.format_cache_control().as_deref(), Some("no-store"));

        let client_only = IrRouteCache {
            max_age: None,
            s_max_age: None,
            stale_while_revalidate: None,
            client_ttl: Some(15),
            scope: None,
        };
        assert!(!client_only.is_empty());
        assert_eq!(client_only.format_cache_control(), None);

        let mut mod_a = SsrIrModule {
            module_id: 1,
            build_hash: 0,
            type_pool: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            tuples: Vec::new(),
            unions: Vec::new(),
            components: Vec::new(),
            functions: Vec::new(),
            routes: vec![IrRoute {
                path: "/docs".to_owned(),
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
                page_async_task_ids: Vec::new(),
                layout_async_task_ids: Vec::new(),
                layout_async_task_ids_by_depth: Vec::new(),
                cache: None,
                not_found: false,
            }],
            rpcs: Vec::new(),
            async_tasks: Vec::new(),
        };
        let mut mod_b = mod_a.clone();
        mod_b.routes[0].cache = Some(public_cache);
        mod_a.build_hash = mod_a.compute_build_hash(b"{}");
        mod_b.build_hash = mod_b.compute_build_hash(b"{}");
        assert_ne!(mod_a.build_hash, mod_b.build_hash);
    }

    #[test]
    fn manifest_enum_rejects_variant_overflow_and_unit_maps_to_slot() {
        assert_eq!(field_layout(IrType::Unit, &[]), (0, 1));
        assert_eq!(
            ManifestFieldType::from_ir_type(IrType::Unit, &[]),
            ManifestFieldType::Slot
        );

        let variants: Vec<IrEnumVariant> = (0..=MAX_ENUM_VARIANTS)
            .map(|idx| IrEnumVariant {
                name: format!("V{idx}"),
                tag_value: format!("V{idx}"),
                byte_size: 0,
                align: 1,
                fields: Vec::new(),
            })
            .collect();
        let schema = IrEnumSchema {
            schema_id: 7,
            name: "HugeEnum".to_owned(),
            tag_field: "type".to_owned(),
            variants,
        };
        assert!(ManifestEnumSchema::try_from_ir(&schema, &[]).is_err());
    }

    #[test]
    fn dev_props_payload_async_slots_round_trip_and_default() {
        let legacy_json = r#"{"protocol_version":1,"route_path":"/","title":"T","head_html":"","build_hash":1,"status":200,"props":"Null"}"#;
        let parsed_legacy: DevPropsPayload = serde_json::from_str(legacy_json).unwrap();
        assert!(parsed_legacy.async_slot_props.is_empty());

        let mut slots = BTreeMap::new();
        slots.insert(
            2,
            IrValue::Struct {
                schema_id: 5,
                fields: vec![("label".to_owned(), IrValue::Str("ready".to_owned()))],
            },
        );
        let payload = DevPropsPayload {
            protocol_version: DEV_PROTOCOL_VERSION,
            route_path: "/stream".to_owned(),
            title: "Stream".to_owned(),
            head_html: String::new(),
            head_header: None,
            build_hash: 42,
            status: 200,
            layout_header: None,
            props: IrValue::Null,
            layout_props: Vec::new(),
            async_slot_props: slots,
        };
        let encoded = serde_json::to_string(&payload).unwrap();
        let decoded: DevPropsPayload = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn prune_dead_structs_preserves_async_task_input_and_loaded_schemas() {
        let mut module = SsrIrModule {
            module_id: 1,
            build_hash: 0,
            type_pool: Vec::new(),
            structs: vec![
                IrStructSchema {
                    schema_id: 1,
                    name: "PageProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 2,
                    name: "SlotFullProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 3,
                    name: "SlotArgs".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 4,
                    name: "SlotLoadedProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 99,
                    name: "DeadStruct".to_owned(),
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
                    schema_id: 1,
                    props_type: IrType::Struct(1),
                    locals: Vec::new(),
                    body: vec![SsrInstr::RenderAsyncBoundary {
                        slot_id: 0,
                        fallback_body: Vec::new(),
                        task_id: 0,
                        input_args: vec![("itemId".to_owned(), IrExpr::ConstStr("abc".to_owned()))],
                    }],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
                IrComponent {
                    name: "Slot".to_owned(),
                    schema_id: 2,
                    props_type: IrType::Struct(2),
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
            rpcs: Vec::new(),
            async_tasks: vec![IrAsyncTask {
                task_id: 0,
                slot_id: 0,
                name: "Slot".to_owned(),
                component_idx: 1,
                props_type: IrType::Struct(2),
                input_props_type: Some(IrType::Struct(3)),
                loaded_props_type: Some(IrType::Struct(4)),
                events: Vec::new(),
            }],
        };

        prune_dead_structs(&mut module);
        let ids: Vec<u16> = module.structs.iter().map(|s| s.schema_id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4]);
    }
}
