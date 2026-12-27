use std::collections::{BTreeMap, HashMap, HashSet};

use kelvac_ir::{
    DiagnosticLevel, GeneratedFile, IrEnumSchema, IrStructSchema, IrType, PluginDiagnostic,
    PluginError, PluginOptions, PluginResponse, SsrIrModule, TransportEmitContext,
    validate_output_path, wire,
};
use kelvac_rs_common::{
    ActionSourceMeta, CodeWriter, RustNameTable, RustTypeOverrides, RustViewAbi, claim_unique,
    collect_referenced_schemas, detect_cyclic_fields, format_rust_field_type_with_overrides,
    format_rust_type_with_overrides, validate_known_options,
};

use crate::ALLOWED_TRANSPORT_OPTIONS;
use crate::plan::normalize_asset_url;

pub(crate) fn emit_hyper_transport(
    ctx: &TransportEmitContext,
) -> Result<PluginResponse, PluginError> {
    let mut diagnostics =
        validate_known_options("transport", &ctx.options, ALLOWED_TRANSPORT_OPTIONS);
    validate_transport_option_types(&ctx.options, &mut diagnostics);
    if diagnostics
        .iter()
        .any(|d| d.level == DiagnosticLevel::Error)
    {
        return Ok(PluginResponse {
            files: Vec::new(),
            diagnostics,
        });
    }

    let file_name = opt_str(&ctx.options, "file_name")
        .filter(|s| !s.is_empty())
        .unwrap_or("transport.gen.rs")
        .to_owned();

    validate_output_path(&file_name).map_err(|source| PluginError::InvalidOutputPath {
        path: file_name.clone(),
        source,
    })?;

    let views_module = opt_str(&ctx.options, "views_module")
        .filter(|s| !s.is_empty())
        .unwrap_or("super::views")
        .to_owned();

    let asset_base = opt_str(&ctx.options, "asset_base")
        .or_else(|| opt_str(&ctx.options, "chunk_base"))
        .filter(|s| !s.is_empty())
        .or_else(|| (!ctx.assets.chunk_base.is_empty()).then_some(ctx.assets.chunk_base.as_str()))
        .unwrap_or(wire::DEFAULT_CHUNK_BASE)
        .to_owned();

    let loader_src = opt_str(&ctx.options, "loader_src")
        .filter(|s| !s.is_empty())
        .unwrap_or("loader.js");
    let loader_asset = normalize_asset_url(loader_src, &asset_base);

    let stylesheet_asset = resolve_optional_asset(
        &ctx.options,
        "stylesheet_href",
        ctx.assets.stylesheet.as_deref().filter(|s| !s.is_empty()),
        &asset_base,
    );

    let nav_asset = resolve_optional_asset(
        &ctx.options,
        "nav_src",
        ctx.assets.has_nav.then_some("nav.js"),
        &asset_base,
    );

    let prefetch_enabled = ctx
        .options
        .get("prefetch")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let prefetch_asset = if !prefetch_enabled {
        None
    } else if let Some(raw) = opt_str(&ctx.options, "prefetch_src") {
        if raw.is_empty() {
            None
        } else {
            Some(normalize_asset_url(raw, &asset_base))
        }
    } else if nav_asset.is_some() {
        None
    } else {
        Some(normalize_asset_url("prefetch.js", &asset_base))
    };

    let secure_cookie = ctx
        .options
        .get("secure_cookie")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);

    let view_abi = match ctx.view_abi.as_ref() {
        Some(val) => match RustViewAbi::from_value(val) {
            Ok(abi) => Some(abi),
            Err(msg) => {
                diagnostics.push(PluginDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: msg,
                    source_file: None,
                    span_start: None,
                    span_end: None,
                });
                return Ok(PluginResponse {
                    files: Vec::new(),
                    diagnostics,
                });
            }
        },
        None => None,
    };

    let emitter = HyperTransportEmitter::new(
        &ctx.ir,
        views_module,
        asset_base,
        loader_asset,
        stylesheet_asset,
        nav_asset,
        prefetch_asset,
        secure_cookie,
        view_abi,
    );
    let content = emitter.emit_module();

    Ok(PluginResponse {
        files: vec![GeneratedFile {
            path: file_name,
            content,
        }],
        diagnostics,
    })
}

pub(crate) struct HyperTransportEmitter<'a> {
    pub(crate) ir: &'a SsrIrModule,
    pub(crate) views_module: String,
    pub(crate) props_module: String,
    pub(crate) asset_base: String,
    pub(crate) loader_asset: String,
    pub(crate) stylesheet_asset: Option<String>,
    pub(crate) nav_asset: Option<String>,
    pub(crate) prefetch_asset: Option<String>,
    pub(crate) secure_cookie: bool,
    pub(crate) structs_by_id: HashMap<u16, &'a IrStructSchema>,
    pub(crate) enums_by_id: HashMap<u16, &'a IrEnumSchema>,
    pub(crate) names: RustNameTable,
    pub(crate) cyclic_struct_fields: HashSet<(u16, usize)>,
    pub(crate) cyclic_enum_fields: HashSet<(u16, usize, usize)>,
    pub(crate) cyclic_union_variants: HashSet<(u16, usize)>,
    pub(crate) rpc_actions: BTreeMap<u32, ActionSourceMeta>,
    pub(crate) rpc_in_struct_names: BTreeMap<u16, String>,
    pub(crate) rpc_in_enum_names: BTreeMap<u16, String>,
    pub(crate) rpc_in_union_names: BTreeMap<u16, String>,
}

impl<'a> HyperTransportEmitter<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        ir: &'a SsrIrModule,
        views_module: String,
        asset_base: String,
        loader_asset: String,
        stylesheet_asset: Option<String>,
        nav_asset: Option<String>,
        prefetch_asset: Option<String>,
        secure_cookie: bool,
        view_abi: Option<RustViewAbi>,
    ) -> Self {
        let structs_by_id: HashMap<u16, &'a IrStructSchema> =
            ir.structs.iter().map(|s| (s.schema_id, s)).collect();
        let enums_by_id: HashMap<u16, &'a IrEnumSchema> =
            ir.enums.iter().map(|e| (e.schema_id, e)).collect();

        let (props_submod, names, cyclic, rpc_actions) = match view_abi {
            Some(abi) => (
                abi.props_module,
                abi.names,
                abi.cyclic_fields,
                abi.rpc_actions,
            ),
            None => (
                "props".to_owned(),
                RustNameTable::new(ir),
                detect_cyclic_fields(ir),
                BTreeMap::new(),
            ),
        };

        let props_module = if props_submod.is_empty() {
            views_module.clone()
        } else {
            format!("{views_module}::{props_submod}")
        };

        let cyclic_struct_fields = cyclic.struct_field_set();
        let cyclic_enum_fields = cyclic.enum_field_set();
        let cyclic_union_variants = cyclic.union_variant_set();
        let (rpc_in_struct_names, rpc_in_enum_names, rpc_in_union_names) =
            compute_rpc_in_schema_names(ir, &structs_by_id, &enums_by_id, &names);

        Self {
            ir,
            views_module,
            props_module,
            asset_base,
            loader_asset,
            stylesheet_asset,
            nav_asset,
            prefetch_asset,
            secure_cookie,
            structs_by_id,
            enums_by_id,
            names,
            cyclic_struct_fields,
            cyclic_enum_fields,
            cyclic_union_variants,
            rpc_actions,
            rpc_in_struct_names,
            rpc_in_enum_names,
            rpc_in_union_names,
        }
    }

    fn emit_module(&self) -> String {
        let mut w = CodeWriter::with_capacity(4096);
        w.line("// @generated by kelvac-transport-rs-hyper. Do not edit.");
        w.blank();

        w.line("#[doc(hidden)]");
        w.line_fmt(format_args!("pub use {} as __views;", self.views_module));
        w.line("#[doc(hidden)]");
        w.line_fmt(format_args!("pub use {} as __props;", self.props_module));
        w.blank();

        w.line_fmt(format_args!(
            "pub const SECURE_COOKIE: bool = {};",
            self.secure_cookie
        ));
        w.line_fmt(format_args!(
            "pub const DEFAULT_ASSET_BASE: &str = {:?};",
            self.asset_base
        ));
        w.blank();

        w.block(
            "fn default_asset_config() -> &'static kelva::AssetConfig",
            |w| {
                w.line(
                    "static CONFIG: std::sync::OnceLock<kelva::AssetConfig> = std::sync::OnceLock::new();",
                );
                w.line("CONFIG.get_or_init(|| kelva::AssetConfig::from_env_or(DEFAULT_ASSET_BASE))");
            },
        );
        w.blank();

        let plans = self.build_plans();

        Self::emit_route_param_structs(&mut w, &plans);
        if !plans.rpc_plans.is_empty() {
            self.emit_rpc_input_schema_defs(&mut w);
        }
        self.emit_handlers_trait(&mut w, &plans);
        self.emit_actions_trait(&mut w, &plans);
        self.emit_router_dispatch(&mut w, &plans);
        self.emit_bind_app_macro(&mut w, &plans);
        self.emit_document_head_helper(&mut w);

        if !plans.rpc_plans.is_empty() {
            self.emit_rpc_dispatch(&mut w, &plans);
            self.emit_rpc_schema_decoders(&mut w, &plans.rpc_plans);
        }

        w.into_string()
    }

    pub(crate) fn views_type(&self, ty: IrType) -> String {
        self.format_ty(ty, Some(&self.props_module), None, "kelva::SealedHandle")
    }

    pub(crate) fn rpc_type(&self, ty: IrType) -> String {
        self.format_ty(
            ty,
            Some(&self.props_module),
            None,
            "kelva::kbp::ServerHandle<()>",
        )
    }

    pub(crate) fn rpc_input_type(&self, ty: IrType) -> String {
        self.format_ty(
            ty,
            Some(&self.props_module),
            Some(""),
            "kelva::kbp::ServerHandle<()>",
        )
    }

    pub(crate) fn bind_app_rpc_input_type(&self, ty: IrType) -> String {
        self.format_ty(
            ty,
            Some("transport::__props"),
            Some("transport"),
            "::kelva::kbp::ServerHandle<()>",
        )
    }

    pub(crate) fn rpc_input_field_type(&self, ty: IrType, boxed: bool) -> String {
        format_rust_field_type_with_overrides(
            self.ir,
            &self.names,
            ty,
            boxed,
            Some(&self.props_module),
            Some(self.rpc_in_overrides("")),
            "kelva::kbp::ServerHandle<()>",
        )
    }

    fn rpc_in_overrides<'b>(&'b self, prefix: &'b str) -> RustTypeOverrides<'b> {
        RustTypeOverrides {
            structs: &self.rpc_in_struct_names,
            enums: &self.rpc_in_enum_names,
            unions: &self.rpc_in_union_names,
            prefix,
        }
    }

    fn format_ty(
        &self,
        ty: IrType,
        props_prefix: Option<&str>,
        rpc_in_prefix: Option<&str>,
        handle_ty: &str,
    ) -> String {
        format_rust_type_with_overrides(
            self.ir,
            &self.names,
            ty,
            props_prefix,
            rpc_in_prefix.map(|p| self.rpc_in_overrides(p)),
            handle_ty,
        )
    }
}

fn opt_str<'a>(options: &'a PluginOptions, key: &str) -> Option<&'a str> {
    options.get(key)?.as_str()
}

fn validate_transport_option_types(
    options: &PluginOptions,
    diagnostics: &mut Vec<PluginDiagnostic>,
) {
    let mut check = |keys: &[&str], ok: fn(&serde_json::Value) -> bool, kind: &str| {
        for &key in keys {
            if let Some(val) = options.get(key)
                && !ok(val)
            {
                diagnostics.push(PluginDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: format!("[transport] plugin option `{key}` must be a {kind}"),
                    source_file: None,
                    span_start: None,
                    span_end: None,
                });
            }
        }
    };
    check(
        &[
            "file_name",
            "views_module",
            "asset_base",
            "chunk_base",
            "loader_src",
            "prefetch_src",
        ],
        serde_json::Value::is_string,
        "string",
    );
    check(
        &["prefetch", "secure_cookie"],
        serde_json::Value::is_boolean,
        "boolean",
    );
    check(
        &["stylesheet_href", "nav_src"],
        |v| v.is_string() || v.is_boolean(),
        "string or boolean",
    );
}

fn compute_rpc_in_schema_names(
    ir: &SsrIrModule,
    structs_by_id: &HashMap<u16, &IrStructSchema>,
    enums_by_id: &HashMap<u16, &IrEnumSchema>,
    names: &RustNameTable,
) -> (
    BTreeMap<u16, String>,
    BTreeMap<u16, String>,
    BTreeMap<u16, String>,
) {
    let (mut reachable_structs, mut reachable_enums, mut reachable_unions) =
        (HashSet::new(), HashSet::new(), HashSet::new());
    for rpc in &ir.rpcs {
        for (_, pty) in &rpc.params {
            collect_referenced_schemas(
                ir,
                structs_by_id,
                enums_by_id,
                *pty,
                &mut reachable_structs,
                &mut reachable_enums,
                &mut reachable_unions,
            );
        }
    }

    let mut used_names = HashSet::new();
    let mut claim_in = |ids: Vec<u16>,
                        reachable: &HashSet<u16>,
                        mk_ty: fn(u16) -> IrType,
                        name_map: &BTreeMap<u16, String>| {
        let mut out = BTreeMap::new();
        for id in ids {
            if reachable.contains(&id)
                && schema_contains_handle(
                    ir,
                    structs_by_id,
                    enums_by_id,
                    mk_ty(id),
                    &mut HashSet::new(),
                )
                && let Some(base) = name_map.get(&id)
            {
                out.insert(
                    id,
                    claim_unique(&mut used_names, format!("{base}RpcIn"), id),
                );
            }
        }
        out
    };

    let struct_in = claim_in(
        ir.structs.iter().map(|s| s.schema_id).collect(),
        &reachable_structs,
        IrType::Struct,
        &names.struct_names,
    );
    let enum_in = claim_in(
        ir.enums.iter().map(|e| e.schema_id).collect(),
        &reachable_enums,
        IrType::TaggedEnum,
        &names.enum_names,
    );
    let union_in = claim_in(
        ir.unions.iter().map(|u| u.schema_id).collect(),
        &reachable_unions,
        IrType::Union,
        &names.union_names,
    );
    (struct_in, enum_in, union_in)
}

fn schema_contains_handle(
    ir: &SsrIrModule,
    structs_by_id: &HashMap<u16, &IrStructSchema>,
    enums_by_id: &HashMap<u16, &IrEnumSchema>,
    ty: IrType,
    visited: &mut HashSet<IrType>,
) -> bool {
    if !visited.insert(ty) {
        return false;
    }
    match ty {
        IrType::ServerHandle { .. } => true,
        IrType::Option(id) | IrType::List(id) | IrType::Set(id) => {
            ir.resolve_type(id).is_some_and(|inner| {
                schema_contains_handle(ir, structs_by_id, enums_by_id, inner, visited)
            })
        }
        IrType::Map(k, v) => {
            ir.resolve_type(k).is_some_and(|kt| {
                schema_contains_handle(ir, structs_by_id, enums_by_id, kt, visited)
            }) || ir.resolve_type(v).is_some_and(|vt| {
                schema_contains_handle(ir, structs_by_id, enums_by_id, vt, visited)
            })
        }
        IrType::Tuple(sid) => ir.resolve_tuple(sid).is_some_and(|schema| {
            schema.elements.iter().any(|&tid| {
                ir.resolve_type(tid).is_some_and(|et| {
                    schema_contains_handle(ir, structs_by_id, enums_by_id, et, visited)
                })
            })
        }),
        IrType::Struct(sid) => structs_by_id.get(&sid).is_some_and(|schema| {
            schema
                .fields
                .iter()
                .any(|f| schema_contains_handle(ir, structs_by_id, enums_by_id, f.ty, visited))
        }),
        IrType::TaggedEnum(sid) => enums_by_id.get(&sid).is_some_and(|schema| {
            schema.variants.iter().any(|v| {
                v.fields
                    .iter()
                    .any(|f| schema_contains_handle(ir, structs_by_id, enums_by_id, f.ty, visited))
            })
        }),
        IrType::Union(sid) => ir.resolve_union(sid).is_some_and(|schema| {
            schema.variants.iter().any(|&tid| {
                ir.resolve_type(tid).is_some_and(|vt| {
                    schema_contains_handle(ir, structs_by_id, enums_by_id, vt, visited)
                })
            })
        }),
        _ => false,
    }
}

fn resolve_optional_asset(
    options: &PluginOptions,
    key: &str,
    default_src: Option<&str>,
    asset_base: &str,
) -> Option<String> {
    match options.get(key) {
        Some(serde_json::Value::String(s)) => {
            (!s.is_empty()).then(|| normalize_asset_url(s, asset_base))
        }
        Some(serde_json::Value::Bool(true)) | None => {
            default_src.map(|s| normalize_asset_url(s, asset_base))
        }
        Some(_) => None,
    }
}
