use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use kelva_kbp::{compute_rpc_id, handle_schema_id};
use kelvac_ir::{
    DiagnosticLevel, DiscoverContext, DiscoverOutput, IrEnumSchema, IrEnumVariant, IrRpcEndpoint,
    IrStructField, IrStructSchema, IrTupleSchema, IrType, IrUnionSchema, PluginDiagnostic, TypeId,
    layout_struct_fields,
};
use kelvac_rs_common::{ActionSourceMeta, validate_known_options};

use crate::ALLOWED_VIEW_OPTIONS;

struct ParsedRustFile {
    display_path: String,
    ast: syn::File,
}

enum LocalTypeDecl<'a> {
    Struct {
        item: &'a syn::ItemStruct,
        source_file: String,
    },
    Enum {
        item: &'a syn::ItemEnum,
        source_file: String,
    },
}

struct DiscoverState<'a> {
    local_decls: HashMap<String, LocalTypeDecl<'a>>,
    duplicate_decls: HashSet<String>,
    type_pool: Vec<IrType>,
    type_pool_map: HashMap<IrType, TypeId>,
    structs: Vec<IrStructSchema>,
    enums: Vec<IrEnumSchema>,
    tuples: Vec<IrTupleSchema>,
    tuple_cache: HashMap<Vec<TypeId>, u16>,
    unions: Vec<IrUnionSchema>,
    named_cache: HashMap<String, IrType>,
    handle_tags: BTreeMap<u16, String>,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    next_schema_id: u16,
    diagnostics: Vec<PluginDiagnostic>,
}

impl<'a> DiscoverState<'a> {
    fn new(
        local_decls: HashMap<String, LocalTypeDecl<'a>>,
        duplicate_decls: HashSet<String>,
    ) -> Self {
        Self {
            local_decls,
            duplicate_decls,
            type_pool: Vec::new(),
            type_pool_map: HashMap::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            tuples: Vec::new(),
            tuple_cache: HashMap::new(),
            unions: Vec::new(),
            named_cache: HashMap::new(),
            handle_tags: BTreeMap::new(),
            rpc_meta: BTreeMap::new(),
            next_schema_id: 1,
            diagnostics: Vec::new(),
        }
    }

    fn alloc_schema_id(&mut self) -> u16 {
        let id = self.next_schema_id;
        self.next_schema_id = self.next_schema_id.saturating_add(1);
        id
    }

    fn intern_type(&mut self, ty: IrType) -> TypeId {
        if let Some(&id) = self.type_pool_map.get(&ty) {
            return id;
        }
        let id = TypeId(self.type_pool.len() as u32);
        self.type_pool.push(ty);
        self.type_pool_map.insert(ty, id);
        id
    }

    fn push_error(&mut self, source_file: &str, message: String) {
        self.diagnostics.push(PluginDiagnostic {
            level: DiagnosticLevel::Error,
            message,
            source_file: Some(source_file.to_owned()),
            span_start: None,
            span_end: None,
        });
    }

    fn require_single_type_arg<'t>(
        &mut self,
        seg: &'t syn::PathSegment,
        type_name: &str,
        source_file: &str,
    ) -> Option<&'t syn::Type> {
        single_type_arg(seg).or_else(|| {
            self.push_error(
                source_file,
                format!("`{type_name}` requires one type argument"),
            );
            None
        })
    }

    fn lower_borrowed_or_type(&mut self, ty: &syn::Type, source_file: &str) -> Option<IrType> {
        let inner = unwrap_type_wrappers(ty);
        if is_path_ident(inner, "str") {
            return Some(IrType::Utf8Str);
        }
        if let syn::Type::Slice(slice) = inner
            && is_path_ident(&slice.elem, "u8")
        {
            return Some(IrType::Bytes);
        }
        self.lower_type(inner, source_file)
    }

    fn lower_type(&mut self, ty: &syn::Type, source_file: &str) -> Option<IrType> {
        let ty = unwrap_type_wrappers(ty);
        match ty {
            syn::Type::Reference(type_ref) => {
                self.lower_borrowed_or_type(&type_ref.elem, source_file)
            }
            syn::Type::Slice(slice) if is_path_ident(&slice.elem, "u8") => Some(IrType::Bytes),
            syn::Type::Path(type_path) => {
                if type_path.qself.is_some() {
                    self.push_error(
                        source_file,
                        "qualified self types are not supported in `#[kelva::action]` signatures"
                            .to_owned(),
                    );
                    return None;
                }
                let Some(seg) = type_path.path.segments.last() else {
                    self.push_error(
                        source_file,
                        "empty type path in `#[kelva::action]` signature".to_owned(),
                    );
                    return None;
                };
                let ident = strip_raw_ident(&seg.ident.to_string()).to_owned();
                match ident.as_str() {
                    "bool" => Some(IrType::Bool),
                    "i32" => Some(IrType::I32),
                    "i64" => Some(IrType::I64),
                    "f64" => Some(IrType::F64),
                    "String" | "str" => Some(IrType::Utf8Str),
                    "TrustedHtml" => Some(IrType::TrustedHtml),
                    "Box" => {
                        self.push_error(
                            source_file,
                            "`Box` is not supported in `#[kelva::action]` signatures; pass the inner type directly".to_owned(),
                        );
                        None
                    }
                    "Cow" => {
                        self.push_error(
                            source_file,
                            "`Cow` is not supported in `#[kelva::action]` signatures; use `String` or `&str` instead".to_owned(),
                        );
                        None
                    }
                    "Option" => {
                        let inner_ast = self.require_single_type_arg(seg, "Option", source_file)?;
                        let inner = self.lower_type(inner_ast, source_file)?;
                        if matches!(inner, IrType::Option(_)) {
                            self.push_error(
                                source_file,
                                "nested `Option<Option<...>>` is not supported in `#[kelva::action]` signatures".to_owned(),
                            );
                            None
                        } else {
                            let tid = self.intern_type(inner);
                            Some(IrType::Option(tid))
                        }
                    }
                    "Vec" => {
                        let elem_ast = self.require_single_type_arg(seg, "Vec", source_file)?;
                        if is_path_ident(elem_ast, "u8") {
                            return Some(IrType::Bytes);
                        }
                        let elem = self.lower_type(elem_ast, source_file)?;
                        let tid = self.intern_type(elem);
                        Some(IrType::List(tid))
                    }
                    "HashMap" => {
                        self.push_error(
                            source_file,
                            "`HashMap` is not supported in `#[kelva::action]` signatures; use `BTreeMap` instead".to_owned(),
                        );
                        None
                    }
                    "BTreeMap" => {
                        let (k_ast, v_ast) = two_type_args(seg).or_else(|| {
                            self.push_error(
                                source_file,
                                "`BTreeMap` requires two type arguments".to_owned(),
                            );
                            None
                        })?;
                        let k = self.lower_type(k_ast, source_file)?;
                        let v = self.lower_type(v_ast, source_file)?;
                        let k_id = self.intern_type(k);
                        let v_id = self.intern_type(v);
                        Some(IrType::Map(k_id, v_id))
                    }
                    "HashSet" => {
                        self.push_error(
                            source_file,
                            "`HashSet` is not supported in `#[kelva::action]` signatures; use `BTreeSet` instead".to_owned(),
                        );
                        None
                    }
                    "BTreeSet" => {
                        let elem_ast = self.require_single_type_arg(seg, &ident, source_file)?;
                        let elem = self.lower_type(elem_ast, source_file)?;
                        let tid = self.intern_type(elem);
                        Some(IrType::Set(tid))
                    }
                    "ServerHandle" | "VaultHandle" => {
                        let stateless = ident == "ServerHandle";
                        let tag_ty = first_type_arg(seg).or_else(|| {
                            self.push_error(
                                source_file,
                                format!(
                                    "`{ident}` requires a type tag argument, e.g. `{ident}<B2BPolicy>`"
                                ),
                            );
                            None
                        })?;
                        let Some(tag_name) = extract_handle_tag_name(tag_ty) else {
                            self.push_error(
                                source_file,
                                format!("`{ident}` type argument must be a named handle tag type"),
                            );
                            return None;
                        };
                        let schema_id = handle_schema_id(&tag_name);
                        self.handle_tags.entry(schema_id).or_insert(tag_name);
                        Some(IrType::ServerHandle {
                            schema_id,
                            stateless,
                        })
                    }
                    other => self.lower_local_named_type(other, source_file),
                }
            }
            syn::Type::Tuple(tuple) if tuple.elems.is_empty() => {
                self.push_error(
                    source_file,
                    "unit type `()` is not supported in Kelva RPC wire signatures; return `bool` or a serializable value".to_owned(),
                );
                None
            }
            syn::Type::Tuple(tuple) => {
                let mut elements = Vec::with_capacity(tuple.elems.len());
                for elem in &tuple.elems {
                    let ety = self.lower_type(elem, source_file)?;
                    elements.push(self.intern_type(ety));
                }
                if let Some(&schema_id) = self.tuple_cache.get(&elements) {
                    return Some(IrType::Tuple(schema_id));
                }
                let schema_id = self.alloc_schema_id();
                self.tuple_cache.insert(elements.clone(), schema_id);
                self.tuples.push(IrTupleSchema {
                    schema_id,
                    elements,
                });
                Some(IrType::Tuple(schema_id))
            }
            _ => {
                self.push_error(
                    source_file,
                    "unsupported Rust type in `#[kelva::action]` signature".to_owned(),
                );
                None
            }
        }
    }

    fn lower_local_named_type(&mut self, name: &str, source_file: &str) -> Option<IrType> {
        if let Some(&cached) = self.named_cache.get(name) {
            return Some(cached);
        }

        if self.duplicate_decls.contains(name) {
            self.push_error(
                source_file,
                format!(
                    "ambiguous Rust type `{name}` in `#[kelva::action]` signature: multiple structs or enums share this name"
                ),
            );
            return None;
        }

        let Some(decl) = self.local_decls.get(name) else {
            self.push_error(
                source_file,
                format!(
                    "unsupported or unknown Rust type `{name}` in `#[kelva::action]` signature"
                ),
            );
            return None;
        };

        match decl {
            LocalTypeDecl::Struct {
                item,
                source_file: decl_file,
            } => {
                let item = *item;
                let decl_file = decl_file.clone();
                let schema_id = self.alloc_schema_id();
                let ir_ty = IrType::Struct(schema_id);
                self.named_cache.insert(name.to_owned(), ir_ty);

                let Some((fields, byte_size, align)) =
                    self.lower_struct_fields(&item.fields, name, &decl_file)
                else {
                    self.named_cache.remove(name);
                    return None;
                };

                self.structs.push(IrStructSchema {
                    schema_id,
                    name: name.to_owned(),
                    byte_size,
                    align,
                    fields,
                });
                Some(ir_ty)
            }
            LocalTypeDecl::Enum {
                item,
                source_file: decl_file,
            } => {
                let item = *item;
                let decl_file = decl_file.clone();
                let schema_id = self.alloc_schema_id();
                let ir_ty = IrType::TaggedEnum(schema_id);
                self.named_cache.insert(name.to_owned(), ir_ty);

                let mut variants = Vec::with_capacity(item.variants.len());
                for variant in &item.variants {
                    let v_name = strip_raw_ident(&variant.ident.to_string()).to_owned();
                    let Some((fields, byte_size, align)) =
                        self.lower_struct_fields(&variant.fields, &v_name, &decl_file)
                    else {
                        self.named_cache.remove(name);
                        return None;
                    };
                    variants.push(IrEnumVariant {
                        tag_value: v_name.clone(),
                        name: v_name,
                        byte_size,
                        align,
                        fields,
                    });
                }

                self.enums.push(IrEnumSchema {
                    schema_id,
                    name: name.to_owned(),
                    tag_field: "type".to_owned(),
                    variants,
                });
                Some(ir_ty)
            }
        }
    }

    fn lower_struct_fields(
        &mut self,
        syn_fields: &syn::Fields,
        owner_name: &str,
        source_file: &str,
    ) -> Option<(Vec<IrStructField>, u32, u32)> {
        match syn_fields {
            syn::Fields::Unit => Some((Vec::new(), 0, 1)),
            syn::Fields::Named(named) => {
                let mut resolved = Vec::with_capacity(named.named.len());
                for field in &named.named {
                    let raw_name = field
                        .ident
                        .as_ref()
                        .map_or_default(|id| strip_raw_ident(&id.to_string()).to_owned());
                    let ty = self.lower_type(&field.ty, source_file)?;
                    resolved.push((snake_to_camel(&raw_name), ty));
                }
                Some(layout_struct_fields(&resolved, &self.type_pool))
            }
            syn::Fields::Unnamed(_) => {
                self.push_error(
                    source_file,
                    format!(
                        "tuple struct or tuple variant `{owner_name}` is not supported in Kelva RPC schemas; use named fields"
                    ),
                );
                None
            }
        }
    }

    fn discover_in_items(
        &mut self,
        items: &[syn::Item],
        source_file: &str,
        mod_path: &mut Vec<String>,
        out_rpcs: &mut Vec<IrRpcEndpoint>,
        used_ts_names: &mut HashSet<String>,
    ) {
        for item in items {
            match item {
                syn::Item::Fn(item_fn) if has_kelva_action_attr(&item_fn.attrs) => {
                    let call_path = build_crate_item_path(mod_path, &item_fn.sig.ident.to_string());
                    self.lower_rpc_fn(
                        &item_fn.sig,
                        "fn",
                        call_path,
                        source_file,
                        out_rpcs,
                        used_ts_names,
                    );
                }
                syn::Item::Impl(item_impl) => {
                    for impl_item in &item_impl.items {
                        if let syn::ImplItem::Fn(method) = impl_item
                            && has_kelva_action_attr(&method.attrs)
                        {
                            let has_receiver = method
                                .sig
                                .inputs
                                .iter()
                                .any(|arg| matches!(arg, syn::FnArg::Receiver(_)));
                            if has_receiver {
                                self.lower_rpc_fn(
                                    &method.sig,
                                    "method",
                                    method.sig.ident.to_string(),
                                    source_file,
                                    out_rpcs,
                                    used_ts_names,
                                );
                            } else if let Some(call_path) = resolve_impl_assoc_path(
                                mod_path,
                                &item_impl.self_ty,
                                &method.sig.ident.to_string(),
                            ) {
                                self.lower_rpc_fn(
                                    &method.sig,
                                    "fn",
                                    call_path,
                                    source_file,
                                    out_rpcs,
                                    used_ts_names,
                                );
                            } else {
                                self.push_error(
                                    source_file,
                                    format!(
                                        "action `{}` inside an impl block without `&self` must target a named type",
                                        method.sig.ident
                                    ),
                                );
                            }
                        }
                    }
                }
                syn::Item::Mod(item_mod) => {
                    if let Some((_, sub_items)) = &item_mod.content {
                        mod_path.push(item_mod.ident.to_string());
                        self.discover_in_items(
                            sub_items,
                            source_file,
                            mod_path,
                            out_rpcs,
                            used_ts_names,
                        );
                        mod_path.pop();
                    }
                }
                _ => {}
            }
        }
    }

    fn lower_rpc_fn(
        &mut self,
        sig: &syn::Signature,
        kind: &'static str,
        call_path: String,
        source_file: &str,
        out_rpcs: &mut Vec<IrRpcEndpoint>,
        used_ts_names: &mut HashSet<String>,
    ) {
        let rust_fn_name = strip_raw_ident(&sig.ident.to_string()).to_owned();
        let mut params = Vec::new();
        let mut param_modes = Vec::new();
        let mut ctx_kind: Option<String> = None;
        let mut ctx_index: Option<usize> = None;
        let mut call_arg_idx = 0usize;
        let mut ok = true;

        for input in &sig.inputs {
            match input {
                syn::FnArg::Receiver(_) => {}
                syn::FnArg::Typed(pat_type) => {
                    let arg_idx = call_arg_idx;
                    call_arg_idx += 1;

                    if let Some(is_mut) = request_context_ref_kind(&pat_type.ty) {
                        if ctx_kind.is_some() {
                            self.push_error(
                                source_file,
                                format!("action `{rust_fn_name}` has multiple context parameters"),
                            );
                            ok = false;
                        } else {
                            ctx_kind = Some(if is_mut { "req_mut" } else { "req_ref" }.to_owned());
                            ctx_index = Some(arg_idx);
                        }
                        continue;
                    }

                    let Some(param_name) = extract_param_name(&pat_type.pat) else {
                        self.push_error(
                            source_file,
                            format!("RPC `{rust_fn_name}` parameters must be simple identifiers"),
                        );
                        ok = false;
                        continue;
                    };

                    if param_name == "actor_hash"
                        && let Some(is_ref) = actor_hash_type_kind(&pat_type.ty)
                    {
                        if ctx_kind.is_some() {
                            self.push_error(
                                source_file,
                                format!("action `{rust_fn_name}` has multiple context parameters"),
                            );
                            ok = false;
                        } else {
                            ctx_kind = Some(
                                if is_ref {
                                    "actor_hash_ref"
                                } else {
                                    "actor_hash"
                                }
                                .to_owned(),
                            );
                            ctx_index = Some(arg_idx);
                        }
                        continue;
                    }

                    let pass_mode = classify_param_pass_mode(&pat_type.ty);
                    if let Some(ir_ty) = self.lower_type(&pat_type.ty, source_file) {
                        if self.has_unsupported_nested_handle(ir_ty) {
                            self.push_error(
                                source_file,
                                format!(
                                    "action `{rust_fn_name}` parameter `{param_name}` nests `ServerHandle` inside a struct, enum, union, or unsupported container; pass `ServerHandle<T>`, `Option<ServerHandle<T>>`, or `Vec<ServerHandle<T>>` directly"
                                ),
                            );
                            ok = false;
                        } else {
                            params.push((param_name, ir_ty));
                            param_modes.push(pass_mode.to_owned());
                        }
                    } else {
                        ok = false;
                    }
                }
            }
        }

        let (ret_ty, is_async, returns_result) = match &sig.output {
            syn::ReturnType::Default => {
                self.push_error(
                    source_file,
                    format!(
                        "RPC `{rust_fn_name}` has unit return type `()`, which is not supported in Kelva IR; return `bool` or a serializable value"
                    ),
                );
                (None, sig.asyncness.is_some(), false)
            }
            syn::ReturnType::Type(_, ret_ast) => {
                let (unwrapped, is_future, returns_result) = inspect_return_type(ret_ast);
                let is_async = sig.asyncness.is_some() || is_future;
                (
                    self.lower_type(unwrapped, source_file),
                    is_async,
                    returns_result,
                )
            }
        };

        let Some(ret_ty) = ret_ty else {
            return;
        };

        if !ok {
            return;
        }

        let ts_name = snake_to_camel(&rust_fn_name);
        if !used_ts_names.insert(ts_name.clone()) {
            self.push_error(
                source_file,
                format!(
                    "duplicate discovered RPC export `{ts_name}` (from Rust function `{rust_fn_name}`)"
                ),
            );
            return;
        }

        let rpc_id = compute_rpc_id(source_file, &rust_fn_name);
        let meta = ActionSourceMeta {
            kind: kind.to_owned(),
            path: call_path.clone(),
            is_async,
            ctx: ctx_kind,
            ctx_index,
            returns_result,
            params: param_modes,
        };
        if let Ok(val) = serde_json::to_value(&meta) {
            self.rpc_meta.insert(rpc_id, val);
        }

        out_rpcs.push(IrRpcEndpoint {
            rpc_id,
            name: rust_fn_name,
            source_file: source_file.to_owned(),
            source_symbol: Some(call_path),
            params,
            ret_ty,
        });
    }

    fn has_unsupported_nested_handle(&self, ty: IrType) -> bool {
        match ty {
            IrType::ServerHandle { .. } => false,
            IrType::Option(id) | IrType::List(id) => {
                self.type_pool
                    .get(id.0 as usize)
                    .is_some_and(|&inner| match inner {
                        IrType::ServerHandle { .. } => false,
                        other => self.type_contains_handle(other, &mut HashSet::new()),
                    })
            }
            other => self.type_contains_handle(other, &mut HashSet::new()),
        }
    }

    fn type_contains_handle(&self, ty: IrType, visited: &mut HashSet<IrType>) -> bool {
        if !visited.insert(ty) {
            return false;
        }
        match ty {
            IrType::ServerHandle { .. } => true,
            IrType::Option(id) | IrType::List(id) | IrType::Set(id) => self
                .type_pool
                .get(id.0 as usize)
                .is_some_and(|&inner| self.type_contains_handle(inner, visited)),
            IrType::Map(k, v) => {
                self.type_pool
                    .get(k.0 as usize)
                    .is_some_and(|&kt| self.type_contains_handle(kt, visited))
                    || self
                        .type_pool
                        .get(v.0 as usize)
                        .is_some_and(|&vt| self.type_contains_handle(vt, visited))
            }
            IrType::Tuple(sid) => {
                self.tuples
                    .iter()
                    .find(|t| t.schema_id == sid)
                    .is_some_and(|schema| {
                        schema.elements.iter().any(|&eid| {
                            self.type_pool
                                .get(eid.0 as usize)
                                .is_some_and(|&et| self.type_contains_handle(et, visited))
                        })
                    })
            }
            IrType::Struct(sid) => self
                .structs
                .iter()
                .find(|s| s.schema_id == sid)
                .is_some_and(|schema| {
                    schema
                        .fields
                        .iter()
                        .any(|f| self.type_contains_handle(f.ty, visited))
                }),
            IrType::TaggedEnum(sid) => {
                self.enums
                    .iter()
                    .find(|e| e.schema_id == sid)
                    .is_some_and(|schema| {
                        schema.variants.iter().any(|v| {
                            v.fields
                                .iter()
                                .any(|f| self.type_contains_handle(f.ty, visited))
                        })
                    })
            }
            IrType::Union(sid) => {
                self.unions
                    .iter()
                    .find(|u| u.schema_id == sid)
                    .is_some_and(|schema| {
                        schema.variants.iter().any(|&vid| {
                            self.type_pool
                                .get(vid.0 as usize)
                                .is_some_and(|&vt| self.type_contains_handle(vt, visited))
                        })
                    })
            }
            _ => false,
        }
    }
}

pub(crate) fn discover_rust_rpcs(ctx: &DiscoverContext) -> DiscoverOutput {
    let mut initial_diagnostics =
        validate_known_options("view", &ctx.options, ALLOWED_VIEW_OPTIONS);
    let project_root = (!ctx.project_root.is_empty()).then(|| Path::new(ctx.project_root.as_str()));

    let mut parsed_files = Vec::with_capacity(ctx.source_files.len());
    for raw_path in &ctx.source_files {
        let display_path = normalize_source_path(raw_path, project_root);
        let source = match fs::read_to_string(raw_path) {
            Ok(text) => text,
            Err(err) => {
                initial_diagnostics.push(PluginDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: format!("failed to read Rust RPC source `{raw_path}`: {err}"),
                    source_file: Some(display_path),
                    span_start: None,
                    span_end: None,
                });
                continue;
            }
        };

        match syn::parse_file(&source) {
            Ok(ast) => parsed_files.push(ParsedRustFile { display_path, ast }),
            Err(err) => {
                initial_diagnostics.push(PluginDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: format!("failed to parse Rust RPC source: {err}"),
                    source_file: Some(display_path),
                    span_start: None,
                    span_end: None,
                });
            }
        }
    }

    let mut local_decls = HashMap::new();
    let mut duplicate_decls = HashSet::new();
    for file in &parsed_files {
        collect_local_type_decls(
            &file.ast.items,
            &file.display_path,
            &mut local_decls,
            &mut duplicate_decls,
        );
    }

    let mut state = DiscoverState::new(local_decls, duplicate_decls);
    state.diagnostics.extend(initial_diagnostics);

    let mut rpcs = Vec::new();
    let mut used_ts_names = HashSet::new();
    for file in &parsed_files {
        let mut mod_path = derive_module_segments(&file.display_path);
        state.discover_in_items(
            &file.ast.items,
            &file.display_path,
            &mut mod_path,
            &mut rpcs,
            &mut used_ts_names,
        );
    }

    DiscoverOutput {
        type_pool: state.type_pool,
        structs: state.structs,
        enums: state.enums,
        tuples: state.tuples,
        unions: state.unions,
        rpcs,
        handle_tags: state.handle_tags,
        rpc_meta: state.rpc_meta,
        files: Vec::new(),
        diagnostics: state.diagnostics,
    }
}

fn collect_local_type_decls<'a>(
    items: &'a [syn::Item],
    source_file: &str,
    out: &mut HashMap<String, LocalTypeDecl<'a>>,
    duplicates: &mut HashSet<String>,
) {
    for item in items {
        match item {
            syn::Item::Struct(s) => {
                let name = strip_raw_ident(&s.ident.to_string()).to_owned();
                if out
                    .insert(
                        name.clone(),
                        LocalTypeDecl::Struct {
                            item: s,
                            source_file: source_file.to_owned(),
                        },
                    )
                    .is_some()
                {
                    duplicates.insert(name);
                }
            }
            syn::Item::Enum(e) => {
                let name = strip_raw_ident(&e.ident.to_string()).to_owned();
                if out
                    .insert(
                        name.clone(),
                        LocalTypeDecl::Enum {
                            item: e,
                            source_file: source_file.to_owned(),
                        },
                    )
                    .is_some()
                {
                    duplicates.insert(name);
                }
            }
            syn::Item::Mod(m) => {
                if let Some((_, sub_items)) = &m.content {
                    collect_local_type_decls(sub_items, source_file, out, duplicates);
                }
            }
            _ => {}
        }
    }
}

fn has_kelva_action_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let segs: Vec<_> = attr.path().segments.iter().collect();
        match segs.as_slice() {
            [a] => a.ident == "action",
            [ns, a] => (ns.ident == "kelva" || ns.ident == "kelva_macros") && a.ident == "action",
            _ => false,
        }
    })
}

fn derive_module_segments(source_file: &str) -> Vec<String> {
    let rel = source_file
        .rsplit_once("/src/")
        .map(|(_, rest)| rest)
        .or_else(|| source_file.strip_prefix("src/"));

    let mut segs: Vec<String> = if let Some(rel_path) = rel {
        let trimmed = rel_path.strip_suffix(".rs").unwrap_or(rel_path);
        trimmed
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        Path::new(source_file)
            .file_stem()
            .and_then(|s| s.to_str())
            .map_or_default(|s| vec![s.to_owned()])
    };

    if segs.len() == 1 && matches!(segs[0].as_str(), "main" | "lib" | "mod") {
        segs.clear();
    } else if segs.last().is_some_and(|s| s == "mod") {
        segs.pop();
    }
    segs
}

fn build_crate_item_path(mod_path: &[String], item_ident: &str) -> String {
    if mod_path.is_empty() {
        format!("crate::{item_ident}")
    } else {
        format!("crate::{}::{item_ident}", mod_path.join("::"))
    }
}

fn resolve_impl_assoc_path(
    mod_path: &[String],
    ty: &syn::Type,
    item_ident: &str,
) -> Option<String> {
    let ty = unwrap_type_wrappers(ty);
    let syn::Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() || tp.path.segments.is_empty() {
        return None;
    }

    let segs: Vec<String> = tp
        .path
        .segments
        .iter()
        .map(|seg| seg.ident.to_string())
        .collect();

    if tp.path.leading_colon.is_some() {
        return Some(format!("::{}::{item_ident}", segs.join("::")));
    }
    if segs[0] == "crate" {
        if segs.len() < 2 {
            return None;
        }
        return Some(format!("{}::{item_ident}", segs.join("::")));
    }

    let mut resolved: Vec<String> = mod_path.to_vec();
    let mut idx = 0usize;
    if segs[0] == "self" {
        idx = 1;
    }
    while idx < segs.len() && segs[idx] == "super" {
        resolved.pop()?;
        idx += 1;
    }
    if idx >= segs.len() {
        return None;
    }
    resolved.extend(segs[idx..].iter().cloned());
    Some(format!("crate::{}::{item_ident}", resolved.join("::")))
}

fn unwrap_type_wrappers(mut ty: &syn::Type) -> &syn::Type {
    loop {
        match ty {
            syn::Type::Group(g) => ty = &g.elem,
            syn::Type::Paren(p) => ty = &p.elem,
            _ => return ty,
        }
    }
}

fn inspect_return_type(ty: &syn::Type) -> (&syn::Type, bool, bool) {
    let mut current = unwrap_type_wrappers(ty);
    let mut is_future = false;
    let mut returns_result = false;

    if let syn::Type::ImplTrait(impl_trait) = current {
        for bound in &impl_trait.bounds {
            if let syn::TypeParamBound::Trait(trait_bound) = bound
                && let Some(last) = trait_bound.path.segments.last()
                && last.ident == "Future"
                && let syn::PathArguments::AngleBracketed(args) = &last.arguments
            {
                for arg in &args.args {
                    if let syn::GenericArgument::AssocType(assoc) = arg
                        && assoc.ident == "Output"
                    {
                        is_future = true;
                        current = unwrap_type_wrappers(&assoc.ty);
                        break;
                    }
                }
            }
        }
    }

    if let syn::Type::Path(type_path) = current
        && type_path.qself.is_none()
        && let Some(last) = type_path.path.segments.last()
        && last.ident == "Result"
        && let Some(ok_ty) = first_type_arg(last)
    {
        returns_result = true;
        current = unwrap_type_wrappers(ok_ty);
    }

    (current, is_future, returns_result)
}

fn request_context_ref_kind(ty: &syn::Type) -> Option<bool> {
    let ty = unwrap_type_wrappers(ty);
    let syn::Type::Reference(type_ref) = ty else {
        return None;
    };
    is_path_ident(&type_ref.elem, "RequestContext").then_some(type_ref.mutability.is_some())
}

fn is_server_handle_type(ty: &syn::Type) -> bool {
    let ty = unwrap_type_wrappers(ty);
    let syn::Type::Path(tp) = ty else {
        return false;
    };
    tp.qself.is_none()
        && tp
            .path
            .segments
            .last()
            .is_some_and(|seg| seg.ident == "ServerHandle" || seg.ident == "VaultHandle")
}

fn classify_param_pass_mode(ty: &syn::Type) -> &'static str {
    let ty = unwrap_type_wrappers(ty);
    match ty {
        syn::Type::Reference(type_ref) => {
            let inner = unwrap_type_wrappers(&type_ref.elem);
            if is_path_ident(inner, "str") {
                "str_ref"
            } else if let syn::Type::Slice(slice) = inner
                && is_path_ident(&slice.elem, "u8")
            {
                "bytes_ref"
            } else if is_server_handle_type(inner) {
                "handle_ref"
            } else {
                "ref"
            }
        }
        _ if is_server_handle_type(ty) => "handle_val",
        syn::Type::Path(tp) if tp.qself.is_none() => {
            if let Some(seg) = tp.path.segments.last() {
                if seg.ident == "Option" && single_type_arg(seg).is_some_and(is_server_handle_type)
                {
                    return "opt_handle_val";
                }
                if seg.ident == "Vec" && single_type_arg(seg).is_some_and(is_server_handle_type) {
                    return "vec_handle_val";
                }
            }
            "val"
        }
        _ => "val",
    }
}

fn extract_param_name(pat: &syn::Pat) -> Option<String> {
    match pat {
        syn::Pat::Ident(pat_ident) => {
            Some(strip_raw_ident(&pat_ident.ident.to_string()).to_owned())
        }
        syn::Pat::Paren(p) => extract_param_name(&p.pat),
        syn::Pat::Type(t) => extract_param_name(&t.pat),
        _ => None,
    }
}

fn actor_hash_type_kind(ty: &syn::Type) -> Option<bool> {
    let ty = unwrap_type_wrappers(ty);
    let (is_ref, inner) = if let syn::Type::Reference(r) = ty {
        (true, unwrap_type_wrappers(&r.elem))
    } else {
        (false, ty)
    };
    let syn::Type::Array(arr) = inner else {
        return None;
    };
    if !is_path_ident(&arr.elem, "u8") {
        return None;
    }
    let is_len_32 = matches!(
        &arr.len,
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(lit_int),
            ..
        }) if lit_int.base10_parse::<usize>().ok() == Some(32)
    );
    is_len_32.then_some(is_ref)
}

fn is_path_ident(ty: &syn::Type, expected: &str) -> bool {
    let ty = unwrap_type_wrappers(ty);
    let syn::Type::Path(tp) = ty else {
        return false;
    };
    tp.qself.is_none()
        && tp
            .path
            .segments
            .last()
            .is_some_and(|seg| seg.ident == expected && seg.arguments.is_none())
}

fn type_args(seg: &syn::PathSegment) -> impl Iterator<Item = &syn::Type> {
    let args = match &seg.arguments {
        syn::PathArguments::AngleBracketed(a) => Some(a.args.iter()),
        _ => None,
    };
    args.into_iter().flatten().filter_map(|arg| match arg {
        syn::GenericArgument::Type(t) => Some(t),
        _ => None,
    })
}

fn first_type_arg(seg: &syn::PathSegment) -> Option<&syn::Type> {
    type_args(seg).next()
}

fn single_type_arg(seg: &syn::PathSegment) -> Option<&syn::Type> {
    let mut types = type_args(seg);
    let first = types.next()?;
    if types.next().is_some() {
        return None;
    }
    Some(first)
}

fn two_type_args(seg: &syn::PathSegment) -> Option<(&syn::Type, &syn::Type)> {
    let mut types = type_args(seg);
    let first = types.next()?;
    let second = types.next()?;
    Some((first, second))
}

fn extract_handle_tag_name(ty: &syn::Type) -> Option<String> {
    let ty = unwrap_type_wrappers(ty);
    let syn::Type::Path(tp) = ty else {
        return None;
    };
    let last = tp.path.segments.last()?;
    Some(strip_raw_ident(&last.ident.to_string()).to_owned())
}

fn normalize_source_path(raw_path: &str, project_root: Option<&Path>) -> String {
    let path = Path::new(raw_path);
    let stripped = project_root.and_then(|root| {
        if let Ok(rel) = path.strip_prefix(root) {
            return Some(rel.to_path_buf());
        }
        let canon_path = fs::canonicalize(path).ok()?;
        let canon_root = fs::canonicalize(root).ok()?;
        canon_path
            .strip_prefix(&canon_root)
            .ok()
            .map(Path::to_path_buf)
    });

    let effective = stripped.as_deref().unwrap_or(path);
    let mut posix = effective.to_string_lossy().replace('\\', "/");
    while let Some(rest) = posix.strip_prefix("./") {
        posix = rest.to_owned();
    }
    posix
}

fn strip_raw_ident(s: &str) -> &str {
    s.strip_prefix("r#").unwrap_or(s)
}

fn snake_to_camel(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capitalize_next = false;
    for ch in input.chars() {
        if ch == '_' {
            if !out.is_empty() {
                capitalize_next = true;
            }
        } else if capitalize_next {
            out.push(ch.to_ascii_uppercase());
            capitalize_next = false;
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        "arg".to_owned()
    } else {
        out
    }
}
