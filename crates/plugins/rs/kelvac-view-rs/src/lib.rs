mod dev_ir;
mod discover;
mod emit;
mod expr;
mod render;
mod schema;

use kelvac_ir::{
    DiscoverContext, DiscoverOutput, PluginError, ViewEmitContext, ViewEmitOutput, ViewPlugin,
};

pub(crate) const ALLOWED_VIEW_OPTIONS: &[&str] = &["file_name", "module_name"];

#[derive(Debug, Default, Clone, Copy)]
pub struct RustViewPlugin;

impl ViewPlugin for RustViewPlugin {
    fn name(&self) -> &'static str {
        "rs"
    }

    fn discover(&self, ctx: &DiscoverContext) -> Result<DiscoverOutput, PluginError> {
        Ok(discover::discover_rust_rpcs(ctx))
    }

    fn emit(&self, ctx: &ViewEmitContext) -> Result<ViewEmitOutput, PluginError> {
        emit::emit_rust_views(ctx)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use kelvac_ir::{
        AssetManifestSummary, IrAsyncTask, IrComponent, IrExpr, IrHandlerProp, IrStructField,
        IrStructSchema, IrType, NodeSlotId, PluginOptions, ScopeSlotId, SsrInstr, SsrIrModule,
    };
    use kelvac_rs_common::ActionSourceMeta;

    use super::*;

    static NEXT_FILE_ID: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn discover_supports_unit_expanded_types_scoped_structs_and_nested_handles() {
        let id = NEXT_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("kelvac-view-discover-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        let file_path = dir.join("src/main.rs");
        fs::write(
            &file_path,
            r"
use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

struct SessionTag;

mod mod_a {
    use super::*;
    pub struct Input {
        pub small: u8,
        pub token: ServerHandle<SessionTag>,
    }

    #[kelva::action]
    pub async fn act_a(input: Input, map: HashMap<String, u32>, ts: SystemTime) -> Result<()> {
        let _ = (input, map, ts);
        Ok(())
    }
}

mod mod_b {
    use super::*;
    pub struct Input {
        pub big: u64,
        pub tags: HashSet<String>,
        pub ratio: f32,
    }

    #[kelva::action]
    pub fn act_b(input: Input, idx: usize, delta: isize) {
        let _ = (input, idx, delta);
    }
}
",
        )
        .unwrap();

        let plugin = RustViewPlugin;
        let out = plugin
            .discover(&DiscoverContext {
                project_root: dir.to_string_lossy().into_owned(),
                source_files: vec![file_path.to_string_lossy().into_owned()],
                options: PluginOptions::new(),
            })
            .unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert!(
            out.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            out.diagnostics
        );
        assert_eq!(out.rpcs.len(), 2);
        assert_eq!(out.structs.len(), 2);

        let act_a = out.rpcs.iter().find(|r| r.name == "act_a").unwrap();
        assert_eq!(act_a.ret_ty, IrType::Unit);
        assert_eq!(act_a.params[2].1, IrType::Timestamp);
        let meta_a = ActionSourceMeta::from_value(&out.rpc_meta[&act_a.rpc_id]).unwrap();
        assert!(meta_a.returns_result);
        assert!(meta_a.local_types.contains_key("crate::mod_a::Input"));

        let act_b = out.rpcs.iter().find(|r| r.name == "act_b").unwrap();
        assert_eq!(act_b.ret_ty, IrType::Unit);
        let meta_b = ActionSourceMeta::from_value(&out.rpc_meta[&act_b.rpc_id]).unwrap();
        assert!(!meta_b.returns_result);
        assert!(meta_b.local_types.contains_key("crate::mod_b::Input"));
    }

    #[test]
    fn emit_views_renders_event_modifiers_and_async_args_queues() {
        let module = SsrIrModule {
            module_id: 1,
            build_hash: 0xABCD_1234,
            type_pool: Vec::new(),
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
                    name: "CardArgs".to_owned(),
                    byte_size: 8,
                    align: 8,
                    fields: vec![IrStructField {
                        name: "slug".to_owned(),
                        ty: IrType::Utf8Str,
                        byte_offset: 0,
                    }],
                },
            ],
            enums: Vec::new(),
            tuples: Vec::new(),
            unions: Vec::new(),
            components: vec![
                IrComponent {
                    name: "ChildBtn".to_owned(),
                    schema_id: 1,
                    props_type: IrType::Struct(1),
                    locals: Vec::new(),
                    body: vec![SsrInstr::WriteForwardedActionAttr {
                        event: "click".to_owned(),
                        prop_name: "onAction".to_owned(),
                        modifiers: 2,
                    }],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: vec!["onAction".to_owned()],
                },
                IrComponent {
                    name: "Parent".to_owned(),
                    schema_id: 1,
                    props_type: IrType::Struct(1),
                    locals: Vec::new(),
                    body: vec![
                        SsrInstr::EncodeScope {
                            dst_scope: ScopeSlotId(0),
                            parent_scope: None,
                            schema_id: None,
                            captures: Vec::new(),
                            signals: Vec::new(),
                        },
                        SsrInstr::AllocNodeId { dst: NodeSlotId(0) },
                        SsrInstr::WriteActionAttr {
                            event: "submit".to_owned(),
                            chunk_sym: "c#h0".to_owned(),
                            scope: ScopeSlotId(0),
                            mount_node: None,
                            modifiers: 1,
                        },
                        SsrInstr::WriteActionAttr {
                            event: "click".to_owned(),
                            chunk_sym: "c#h1".to_owned(),
                            scope: ScopeSlotId(0),
                            mount_node: Some(NodeSlotId(0)),
                            modifiers: 3,
                        },
                        SsrInstr::RenderChild {
                            component_idx: 0,
                            props_expr: IrExpr::StructLit {
                                schema_id: 1,
                                fields: Vec::new(),
                            },
                            default_slot: None,
                            named_slots: Vec::new(),
                            prop_signals: Vec::new(),
                            handler_props: vec![IrHandlerProp {
                                prop_name: "onAction".to_owned(),
                                chunk_sym: "c#h2".to_owned(),
                                scope: ScopeSlotId(0),
                                mount_node: None,
                                modifiers: 1,
                            }],
                        },
                        SsrInstr::RenderAsyncBoundary {
                            slot_id: 0,
                            fallback_body: Vec::new(),
                            task_id: 7,
                            input_args: vec![(
                                "slug".to_owned(),
                                IrExpr::ConstStr("kelva".to_owned()),
                            )],
                        },
                    ],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
            ],
            functions: Vec::new(),
            routes: Vec::new(),
            rpcs: Vec::new(),
            async_tasks: vec![IrAsyncTask {
                task_id: 7,
                slot_id: 0,
                name: "Card".to_owned(),
                component_idx: 0,
                props_type: IrType::Struct(1),
                input_props_type: Some(IrType::Struct(2)),
                loaded_props_type: Some(IrType::Struct(1)),
                events: Vec::new(),
            }],
        };

        let out = RustViewPlugin
            .emit(&ViewEmitContext {
                project_root: String::new(),
                ir: std::sync::Arc::new(module),
                assets: AssetManifestSummary::default(),
                rpc_meta: BTreeMap::new(),
                options: PluginOptions::new(),
            })
            .unwrap();
        assert_eq!(out.diagnostics.len(), 0);
        let code = &out.files[0].content;
        assert!(code.contains("b\"||1\\\"\""));
        assert!(code.contains("b\"|3\\\"\""));
        assert!(code.contains("let __mods = __hmods | 2u8;"));
        assert!(code.contains("pub fn __push_async_args_7(args: props::CardArgs)"));
        assert!(code.contains("pub fn __take_async_args_7() -> Option<props::CardArgs>"));
        assert!(
            code.contains(
                "__push_async_args_7(props::CardArgs { slug: String::from(\"kelva\") });"
            )
        );
    }

    #[test]
    fn discover_rejects_non_ord_keys_and_mut_refs_skips_cfg_test_and_escapes_impl_mod_keywords() {
        let id = NEXT_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kelvac-view-discover-checks-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        let file_path = dir.join("src/main.rs");
        fs::write(
            &file_path,
            r"
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub struct KeyStruct {
    pub id: i32,
}

pub enum KeyEnum {
    A,
    B,
}

struct Tag;

pub mod r#type {
    pub struct Service;

    impl Service {
        #[kelva::action]
        pub fn run(ok_map: BTreeMap<(String, i64), i32>, ok_set: BTreeSet<Option<u64>>) {
            let _ = (ok_map, ok_set);
        }
    }
}

#[kelva::action]
pub fn bad_struct_key(m: HashMap<KeyStruct, i32>) {
    let _ = m;
}

#[kelva::action]
pub fn bad_enum_set(s: HashSet<KeyEnum>) {
    let _ = s;
}

#[kelva::action]
pub fn bad_nested_float_key(m: BTreeMap<Option<Vec<(String, f32)>>, i32>) {
    let _ = m;
}

#[kelva::action]
pub fn bad_handle_set(s: BTreeSet<ServerHandle<Tag>>) {
    let _ = s;
}

#[kelva::action]
pub fn bad_mut_ref(x: &mut String) {
    let _ = x;
}

#[cfg(test)]
mod tests {
    pub struct KeyStruct {
        pub other: String,
    }

    #[kelva::action]
    pub fn ignored_test_action(x: &mut String) {
        let _ = x;
    }
}
",
        )
        .unwrap();

        let out = RustViewPlugin
            .discover(&DiscoverContext {
                project_root: dir.to_string_lossy().into_owned(),
                source_files: vec![file_path.to_string_lossy().into_owned()],
                options: PluginOptions::new(),
            })
            .unwrap();
        let _ = fs::remove_dir_all(&dir);

        // Only `r#type::Service::run` succeeds; `tests::ignored_test_action` is skipped.
        assert_eq!(out.rpcs.len(), 1);
        assert_eq!(out.rpcs[0].name, "run");
        let meta = ActionSourceMeta::from_value(&out.rpc_meta[&out.rpcs[0].rpc_id]).unwrap();
        assert_eq!(meta.path, "crate::r#type::Service::run");

        // Four non-Ord errors + one `&mut T` error; none from `#[cfg(test)] mod tests`.
        assert_eq!(
            out.diagnostics.len(),
            5,
            "unexpected diagnostics: {:?}",
            out.diagnostics
        );
        assert_eq!(
            out.diagnostics
                .iter()
                .filter(|d| d.message.contains("must lower to an `Ord` type"))
                .count(),
            4
        );
        assert_eq!(
            out.diagnostics
                .iter()
                .filter(|d| d.message.contains("mutable reference parameters"))
                .count(),
            1
        );
    }
}
