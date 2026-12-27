use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use kelva_kbp::{compute_rpc_id, handle_schema_id};
use kelvac_ir::{
    DiagnosticLevel, DiscoverContext, DiscoverOutput, IrEnumSchema, IrEnumVariant, IrRpcEndpoint,
    IrStructField, IrStructSchema, IrTupleSchema, IrType, IrUnionSchema, MAX_ENUM_VARIANTS,
    PluginDiagnostic, TypeId, layout_struct_fields,
};
use kelvac_rs_common::{
    ActionLocalTypeDef, ActionSourceMeta, ActionTypeSpec, escape_rust_ident, validate_known_options,
};

use crate::ALLOWED_VIEW_OPTIONS;

struct ParsedRustFile {
    display_path: String,
    ast: syn::File,
}

#[derive(Clone)]
enum LocalTypeDecl<'a> {
    Struct {
        item: &'a syn::ItemStruct,
        source_file: String,
        mod_path: Vec<String>,
    },
    Enum {
        item: &'a syn::ItemEnum,
        source_file: String,
        mod_path: Vec<String>,
    },
}

struct DiscoverState<'a> {
    scoped_decls: HashMap<(Vec<String>, String), LocalTypeDecl<'a>>,
    duplicate_scoped_decls: HashSet<(Vec<String>, String)>,
    bare_decls: HashMap<String, LocalTypeDecl<'a>>,
    duplicate_bare_decls: HashSet<String>,
    type_pool: Vec<IrType>,
    type_pool_map: HashMap<IrType, TypeId>,
    structs: Vec<IrStructSchema>,
    enums: Vec<IrEnumSchema>,
    tuples: Vec<IrTupleSchema>,
    tuple_cache: HashMap<Vec<TypeId>, u16>,
    unions: Vec<IrUnionSchema>,
    named_cache: HashMap<(Vec<String>, String), (IrType, String)>,
    local_type_defs: BTreeMap<String, ActionLocalTypeDef>,
    handle_tags: BTreeMap<u16, String>,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    next_schema_id: u16,
    diagnostics: Vec<PluginDiagnostic>,
}

impl<'a> DiscoverState<'a> {
    fn new(
        scoped_decls: HashMap<(Vec<String>, String), LocalTypeDecl<'a>>,
        duplicate_scoped_decls: HashSet<(Vec<String>, String)>,
        bare_decls: HashMap<String, LocalTypeDecl<'a>>,
        duplicate_bare_decls: HashSet<String>,
    ) -> Self {
        Self {
            scoped_decls,
            duplicate_scoped_decls,
            bare_decls,
            duplicate_bare_decls,
            type_pool: Vec::new(),
            type_pool_map: HashMap::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            tuples: Vec::new(),
            tuple_cache: HashMap::new(),
            unions: Vec::new(),
            named_cache: HashMap::new(),
            local_type_defs: BTreeMap::new(),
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

    fn lower_borrowed_or_type(
        &mut self,
        ty: &syn::Type,
        current_mod: &[String],
        source_file: &str,
    ) -> Option<(IrType, ActionTypeSpec)> {
        let inner = unwrap_type_wrappers(ty);
        if is_path_ident(inner, "str") {
            return Some((IrType::Utf8Str, ActionTypeSpec::BorrowStr));
        }
        if let syn::Type::Slice(slice) = inner
            && is_path_ident(&slice.elem, "u8")
        {
            return Some((IrType::Bytes, ActionTypeSpec::BorrowBytes));
        }
        let (ir_ty, inner_spec) =
            self.lower_type_with_spec(inner, current_mod, source_file, false)?;
        Some((ir_ty, ActionTypeSpec::Borrow(Box::new(inner_spec))))
    }

    fn is_ir_type_ord(&self, ty: IrType) -> bool {
        match ty {
            IrType::Unit
            | IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::Utf8Str
            | IrType::TrustedHtml
            | IrType::Bytes
            | IrType::Timestamp => true,
            IrType::F64
            | IrType::Struct(_)
            | IrType::TaggedEnum(_)
            | IrType::Union(_)
            | IrType::ServerHandle { .. } => false,
            IrType::Option(id) | IrType::List(id) | IrType::Set(id) => self
                .type_pool
                .get(id.0 as usize)
                .is_some_and(|inner| self.is_ir_type_ord(*inner)),
            IrType::Map(k_id, v_id) => {
                self.type_pool
                    .get(k_id.0 as usize)
                    .is_some_and(|k| self.is_ir_type_ord(*k))
                    && self
                        .type_pool
                        .get(v_id.0 as usize)
                        .is_some_and(|v| self.is_ir_type_ord(*v))
            }
            IrType::Tuple(sid) => {
                self.tuples
                    .iter()
                    .find(|t| t.schema_id == sid)
                    .is_some_and(|t| {
                        t.elements.iter().all(|eid| {
                            self.type_pool
                                .get(eid.0 as usize)
                                .is_some_and(|et| self.is_ir_type_ord(*et))
                        })
                    })
            }
        }
    }

    fn require_ord_type(&mut self, ty: IrType, ident: &str, role: &str, source_file: &str) -> bool {
        if self.is_ir_type_ord(ty) {
            return true;
        }
        self.push_error(
            source_file,
            format!(
                "`{ident}` {role} type must lower to an `Ord` type in `#[kelva::action]` signatures (`f32`, `f64`, `u32`, structs, enums, unions, handles, and containers holding them do not implement `Ord`)"
            ),
        );
        false
    }

    fn lower_type_with_spec(
        &mut self,
        ty: &syn::Type,
        current_mod: &[String],
        source_file: &str,
        allow_borrow: bool,
    ) -> Option<(IrType, ActionTypeSpec)> {
        let ty = unwrap_type_wrappers(ty);
        match ty {
            syn::Type::Reference(type_ref) => {
                if type_ref.mutability.is_some() {
                    self.push_error(
                        source_file,
                        "mutable reference parameters (`&mut T`) are not supported in `#[kelva::action]` signatures; use an owned type or `&T` instead (only `&mut RequestContext` is allowed)".to_owned(),
                    );
                    return None;
                }
                if !allow_borrow {
                    self.push_error(
                        source_file,
                        "borrowed reference types (`&str`, `&[u8]`, `&T`) are only supported as top-level `#[kelva::action]` parameters; use owned types (`String`, `Vec<u8>`, `T`) inside containers, structs, enums, and return types".to_owned(),
                    );
                    return None;
                }
                self.lower_borrowed_or_type(&type_ref.elem, current_mod, source_file)
            }
            syn::Type::Slice(slice) if is_path_ident(&slice.elem, "u8") => {
                if !allow_borrow {
                    self.push_error(
                        source_file,
                        "slice type `[u8]` is not supported here in `#[kelva::action]` signatures; use `Vec<u8>` instead".to_owned(),
                    );
                    return None;
                }
                Some((IrType::Bytes, ActionTypeSpec::BorrowBytes))
            }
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
                    "bool" => Some((IrType::Bool, ActionTypeSpec::Identity)),
                    "i32" => Some((IrType::I32, ActionTypeSpec::Identity)),
                    "i64" => Some((IrType::I64, ActionTypeSpec::Identity)),
                    "f64" => Some((IrType::F64, ActionTypeSpec::Identity)),
                    "u8" | "u16" | "i8" | "i16" => {
                        Some((IrType::I32, ActionTypeSpec::IntNarrow(ident)))
                    }
                    "u32" => Some((IrType::F64, ActionTypeSpec::U32)),
                    "f32" => Some((IrType::F64, ActionTypeSpec::F32)),
                    "u64" => Some((IrType::I64, ActionTypeSpec::U64)),
                    "usize" => Some((IrType::I64, ActionTypeSpec::Usize)),
                    "isize" => Some((IrType::I64, ActionTypeSpec::Isize)),
                    "SystemTime" => Some((IrType::Timestamp, ActionTypeSpec::SystemTime)),
                    "String" | "str" => Some((IrType::Utf8Str, ActionTypeSpec::Identity)),
                    "TrustedHtml" => Some((IrType::TrustedHtml, ActionTypeSpec::Identity)),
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
                        let (inner, inner_spec) =
                            self.lower_type_with_spec(inner_ast, current_mod, source_file, false)?;
                        if matches!(inner, IrType::Option(_)) {
                            self.push_error(
                                source_file,
                                "nested `Option<Option<...>>` is not supported in `#[kelva::action]` signatures".to_owned(),
                            );
                            None
                        } else {
                            let tid = self.intern_type(inner);
                            Some((
                                IrType::Option(tid),
                                ActionTypeSpec::Option(Box::new(inner_spec)),
                            ))
                        }
                    }
                    "Vec" => {
                        let elem_ast = self.require_single_type_arg(seg, "Vec", source_file)?;
                        if is_path_ident(elem_ast, "u8") {
                            return Some((IrType::Bytes, ActionTypeSpec::Identity));
                        }
                        let (elem, elem_spec) =
                            self.lower_type_with_spec(elem_ast, current_mod, source_file, false)?;
                        let tid = self.intern_type(elem);
                        Some((IrType::List(tid), ActionTypeSpec::Vec(Box::new(elem_spec))))
                    }
                    "HashMap" | "BTreeMap" => {
                        let (k_ast, v_ast) = two_type_args(seg).or_else(|| {
                            self.push_error(
                                source_file,
                                format!("`{ident}` requires two type arguments"),
                            );
                            None
                        })?;
                        let (k, k_spec) =
                            self.lower_type_with_spec(k_ast, current_mod, source_file, false)?;
                        if !self.require_ord_type(k, &ident, "key", source_file) {
                            return None;
                        }
                        let (v, v_spec) =
                            self.lower_type_with_spec(v_ast, current_mod, source_file, false)?;
                        let (k_id, v_id) = (self.intern_type(k), self.intern_type(v));
                        let spec = if ident == "HashMap" {
                            ActionTypeSpec::HashMap(Box::new(k_spec), Box::new(v_spec))
                        } else {
                            ActionTypeSpec::BTreeMap(Box::new(k_spec), Box::new(v_spec))
                        };
                        Some((IrType::Map(k_id, v_id), spec))
                    }
                    "HashSet" | "BTreeSet" => {
                        let elem_ast = self.require_single_type_arg(seg, &ident, source_file)?;
                        let (elem, elem_spec) =
                            self.lower_type_with_spec(elem_ast, current_mod, source_file, false)?;
                        if !self.require_ord_type(elem, &ident, "element", source_file) {
                            return None;
                        }
                        let tid = self.intern_type(elem);
                        let spec = if ident == "HashSet" {
                            ActionTypeSpec::HashSet(Box::new(elem_spec))
                        } else {
                            ActionTypeSpec::BTreeSet(Box::new(elem_spec))
                        };
                        Some((IrType::Set(tid), spec))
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
                        Some((
                            IrType::ServerHandle {
                                schema_id,
                                stateless,
                            },
                            ActionTypeSpec::Handle,
                        ))
                    }
                    _ => self.lower_local_path_type(&type_path.path, current_mod, source_file),
                }
            }
            syn::Type::Tuple(tuple) if tuple.elems.is_empty() => {
                Some((IrType::Unit, ActionTypeSpec::Identity))
            }
            syn::Type::Tuple(tuple) => {
                let mut elements = Vec::with_capacity(tuple.elems.len());
                let mut elem_specs = Vec::with_capacity(tuple.elems.len());
                for elem in &tuple.elems {
                    let (ety, espec) =
                        self.lower_type_with_spec(elem, current_mod, source_file, false)?;
                    elements.push(self.intern_type(ety));
                    elem_specs.push(espec);
                }
                let spec = ActionTypeSpec::Tuple(elem_specs);
                if let Some(&schema_id) = self.tuple_cache.get(&elements) {
                    return Some((IrType::Tuple(schema_id), spec));
                }
                let schema_id = self.alloc_schema_id();
                self.tuple_cache.insert(elements.clone(), schema_id);
                self.tuples.push(IrTupleSchema {
                    schema_id,
                    elements,
                });
                Some((IrType::Tuple(schema_id), spec))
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

    fn resolve_local_decl(
        &self,
        path: &syn::Path,
        current_mod: &[String],
    ) -> Result<Option<(String, LocalTypeDecl<'a>)>, String> {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|s| strip_raw_ident(&s.ident.to_string()).to_owned())
            .collect();
        let Some(name) = segs.last().cloned() else {
            return Ok(None);
        };

        let ambiguous = || {
            Err(format!(
                "ambiguous Rust type `{name}` in `#[kelva::action]` signature: multiple structs or enums share this name"
            ))
        };
        if path.leading_colon.is_none() && segs.len() == 1 {
            for depth in (0..=current_mod.len()).rev() {
                let key = (current_mod[..depth].to_vec(), name.clone());
                if self.duplicate_scoped_decls.contains(&key) {
                    return ambiguous();
                }
                if let Some(decl) = self.scoped_decls.get(&key) {
                    return Ok(Some((name, decl.clone())));
                }
            }
            if self.duplicate_bare_decls.contains(&name) {
                return ambiguous();
            }
            if let Some(decl) = self.bare_decls.get(&name) {
                return Ok(Some((name, decl.clone())));
            }
            return Ok(None);
        }

        if path.leading_colon.is_some() {
            return Ok(None);
        }

        let prefix = &segs[..segs.len() - 1];
        let mut candidates: Vec<Vec<String>> = Vec::new();
        if prefix[0] == "crate" {
            candidates.push(prefix[1..].to_vec());
        } else {
            let mut rel = current_mod.to_vec();
            let mut idx = usize::from(prefix[0] == "self");
            let mut super_ok = true;
            while idx < prefix.len() && prefix[idx] == "super" {
                if rel.pop().is_none() {
                    super_ok = false;
                    break;
                }
                idx += 1;
            }
            if super_ok {
                rel.extend(prefix[idx..].iter().cloned());
                candidates.push(rel);
            }
            if prefix[0] != "self" && prefix[0] != "super" && !current_mod.is_empty() {
                candidates.push(prefix.to_vec());
            }
        }

        for cand_mod in candidates {
            let key = (cand_mod, name.clone());
            if self.duplicate_scoped_decls.contains(&key) {
                return ambiguous();
            }
            if let Some(decl) = self.scoped_decls.get(&key) {
                return Ok(Some((name, decl.clone())));
            }
        }

        Ok(None)
    }

    fn lower_local_path_type(
        &mut self,
        path: &syn::Path,
        current_mod: &[String],
        source_file: &str,
    ) -> Option<(IrType, ActionTypeSpec)> {
        let display_name = path
            .segments
            .last()
            .map_or_default(|s| strip_raw_ident(&s.ident.to_string()).to_owned());
        let resolved = match self.resolve_local_decl(path, current_mod) {
            Ok(Some(res)) => res,
            Ok(None) => {
                self.push_error(
                    source_file,
                    format!(
                        "unsupported or unknown Rust type `{display_name}` in `#[kelva::action]` signature"
                    ),
                );
                return None;
            }
            Err(err_msg) => {
                self.push_error(source_file, err_msg);
                return None;
            }
        };

        let (name, decl) = resolved;
        let decl_mod = match &decl {
            LocalTypeDecl::Struct { mod_path, .. } | LocalTypeDecl::Enum { mod_path, .. } => {
                mod_path.clone()
            }
        };
        let cache_key = (decl_mod.clone(), name.clone());
        if let Some((cached_ty, cached_path)) = self.named_cache.get(&cache_key) {
            return Some((*cached_ty, ActionTypeSpec::LocalType(cached_path.clone())));
        }

        let rust_path = build_crate_item_path(&decl_mod, &escape_rust_ident(&name));

        match decl {
            LocalTypeDecl::Struct {
                item,
                source_file: decl_file,
                mod_path: struct_mod,
            } => {
                let schema_id = self.alloc_schema_id();
                let ir_ty = IrType::Struct(schema_id);
                self.named_cache
                    .insert(cache_key.clone(), (ir_ty, rust_path.clone()));

                let Some((fields, byte_size, align, field_specs)) =
                    self.lower_struct_fields(&item.fields, &name, &struct_mod, &decl_file)
                else {
                    self.named_cache.remove(&cache_key);
                    return None;
                };

                self.structs.push(IrStructSchema {
                    schema_id,
                    name,
                    byte_size,
                    align,
                    fields,
                });
                self.local_type_defs.insert(
                    rust_path.clone(),
                    ActionLocalTypeDef::Struct {
                        rust_path: rust_path.clone(),
                        fields: field_specs,
                    },
                );
                Some((ir_ty, ActionTypeSpec::LocalType(rust_path)))
            }
            LocalTypeDecl::Enum {
                item,
                source_file: decl_file,
                mod_path: enum_mod,
            } => {
                if item.variants.len() > MAX_ENUM_VARIANTS {
                    self.push_error(
                        &decl_file,
                        format!(
                            "enum `{name}` has {} variants, exceeding the KBP wire limit of {MAX_ENUM_VARIANTS}",
                            item.variants.len()
                        ),
                    );
                    return None;
                }
                let schema_id = self.alloc_schema_id();
                let ir_ty = IrType::TaggedEnum(schema_id);
                self.named_cache
                    .insert(cache_key.clone(), (ir_ty, rust_path.clone()));

                let mut variants = Vec::with_capacity(item.variants.len());
                let mut variant_specs = Vec::with_capacity(item.variants.len());
                for variant in &item.variants {
                    let v_name = strip_raw_ident(&variant.ident.to_string()).to_owned();
                    let Some((fields, byte_size, align, field_specs)) =
                        self.lower_struct_fields(&variant.fields, &v_name, &enum_mod, &decl_file)
                    else {
                        self.named_cache.remove(&cache_key);
                        return None;
                    };
                    variant_specs.push((escape_rust_ident(&v_name), field_specs));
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
                    name,
                    tag_field: "type".to_owned(),
                    variants,
                });
                self.local_type_defs.insert(
                    rust_path.clone(),
                    ActionLocalTypeDef::Enum {
                        rust_path: rust_path.clone(),
                        variants: variant_specs,
                    },
                );
                Some((ir_ty, ActionTypeSpec::LocalType(rust_path)))
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn lower_struct_fields(
        &mut self,
        syn_fields: &syn::Fields,
        owner_name: &str,
        current_mod: &[String],
        source_file: &str,
    ) -> Option<(Vec<IrStructField>, u32, u32, Vec<(String, ActionTypeSpec)>)> {
        match syn_fields {
            syn::Fields::Unit => Some((Vec::new(), 0, 1, Vec::new())),
            syn::Fields::Named(named) => {
                let mut resolved = Vec::with_capacity(named.named.len());
                let mut field_specs = Vec::with_capacity(named.named.len());
                for field in &named.named {
                    let raw_name = field
                        .ident
                        .as_ref()
                        .map_or_default(|id| strip_raw_ident(&id.to_string()).to_owned());
                    let (ty, spec) =
                        self.lower_type_with_spec(&field.ty, current_mod, source_file, false)?;
                    resolved.push((snake_to_camel(&raw_name), ty));
                    field_specs.push((escape_rust_ident(&raw_name), spec));
                }
                let (ir_fields, byte_size, align) =
                    layout_struct_fields(&resolved, &self.type_pool);
                Some((ir_fields, byte_size, align, field_specs))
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
                        mod_path,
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
                                    mod_path,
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
                                    mod_path,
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
                    if !has_cfg_test_attr(&item_mod.attrs)
                        && let Some((_, sub_items)) = &item_mod.content
                    {
                        mod_path.push(strip_raw_ident(&item_mod.ident.to_string()).to_owned());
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

    #[allow(clippy::too_many_arguments)]
    fn lower_rpc_fn(
        &mut self,
        sig: &syn::Signature,
        kind: &'static str,
        call_path: String,
        current_mod: &[String],
        source_file: &str,
        out_rpcs: &mut Vec<IrRpcEndpoint>,
        used_ts_names: &mut HashSet<String>,
    ) {
        let rust_fn_name = strip_raw_ident(&sig.ident.to_string()).to_owned();
        let mut params = Vec::new();
        let mut param_modes = Vec::new();
        let mut param_specs = Vec::new();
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
                    if let Some((ir_ty, pspec)) =
                        self.lower_type_with_spec(&pat_type.ty, current_mod, source_file, true)
                    {
                        params.push((param_name, ir_ty));
                        param_modes.push(pass_mode.to_owned());
                        param_specs.push(pspec);
                    } else {
                        ok = false;
                    }
                }
            }
        }

        let (ret_pair, is_async, returns_result) = match &sig.output {
            syn::ReturnType::Default => (
                Some((IrType::Unit, ActionTypeSpec::Identity)),
                sig.asyncness.is_some(),
                false,
            ),
            syn::ReturnType::Type(_, ret_ast) => {
                let (unwrapped, is_future, returns_result) = inspect_return_type(ret_ast);
                let is_async = sig.asyncness.is_some() || is_future;
                (
                    self.lower_type_with_spec(unwrapped, current_mod, source_file, false),
                    is_async,
                    returns_result,
                )
            }
        };

        let Some((ret_ty, ret_spec)) = ret_pair else {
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

        let mut local_types = BTreeMap::new();
        for pspec in &param_specs {
            self.collect_reachable_local_types(pspec, &mut local_types);
        }
        self.collect_reachable_local_types(&ret_spec, &mut local_types);

        let rpc_id = compute_rpc_id(source_file, &rust_fn_name);
        let meta = ActionSourceMeta {
            kind: kind.to_owned(),
            path: call_path.clone(),
            is_async,
            ctx: ctx_kind,
            ctx_index,
            returns_result,
            params: param_modes,
            param_specs,
            ret_spec: Some(ret_spec),
            local_types,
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

    fn collect_reachable_local_types(
        &self,
        spec: &ActionTypeSpec,
        out: &mut BTreeMap<String, ActionLocalTypeDef>,
    ) {
        match spec {
            ActionTypeSpec::Borrow(inner)
            | ActionTypeSpec::Option(inner)
            | ActionTypeSpec::Vec(inner)
            | ActionTypeSpec::BTreeSet(inner)
            | ActionTypeSpec::HashSet(inner) => self.collect_reachable_local_types(inner, out),
            ActionTypeSpec::BTreeMap(k, v) | ActionTypeSpec::HashMap(k, v) => {
                self.collect_reachable_local_types(k, out);
                self.collect_reachable_local_types(v, out);
            }
            ActionTypeSpec::Tuple(elems) => {
                for elem in elems {
                    self.collect_reachable_local_types(elem, out);
                }
            }
            ActionTypeSpec::LocalType(rust_path) => {
                if !out.contains_key(rust_path)
                    && let Some(def) = self.local_type_defs.get(rust_path)
                {
                    out.insert(rust_path.clone(), def.clone());
                    match def {
                        ActionLocalTypeDef::Struct { fields, .. } => {
                            for (_, fspec) in fields {
                                self.collect_reachable_local_types(fspec, out);
                            }
                        }
                        ActionLocalTypeDef::Enum { variants, .. } => {
                            for (_, vfields) in variants {
                                for (_, fspec) in vfields {
                                    self.collect_reachable_local_types(fspec, out);
                                }
                            }
                        }
                    }
                }
            }
            ActionTypeSpec::Identity
            | ActionTypeSpec::BorrowStr
            | ActionTypeSpec::BorrowBytes
            | ActionTypeSpec::IntNarrow(_)
            | ActionTypeSpec::U32
            | ActionTypeSpec::F32
            | ActionTypeSpec::U64
            | ActionTypeSpec::Usize
            | ActionTypeSpec::Isize
            | ActionTypeSpec::SystemTime
            | ActionTypeSpec::Handle => {}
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

    let mut scoped_decls = HashMap::new();
    let mut duplicate_scoped_decls = HashSet::new();
    let mut bare_decls = HashMap::new();
    let mut duplicate_bare_decls = HashSet::new();
    for file in &parsed_files {
        let mut mod_path = derive_module_segments(&file.display_path);
        collect_local_type_decls(
            &file.ast.items,
            &file.display_path,
            &mut mod_path,
            &mut scoped_decls,
            &mut duplicate_scoped_decls,
            &mut bare_decls,
            &mut duplicate_bare_decls,
        );
    }

    let mut state = DiscoverState::new(
        scoped_decls,
        duplicate_scoped_decls,
        bare_decls,
        duplicate_bare_decls,
    );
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
    mod_path: &mut Vec<String>,
    scoped_out: &mut HashMap<(Vec<String>, String), LocalTypeDecl<'a>>,
    duplicate_scoped: &mut HashSet<(Vec<String>, String)>,
    bare_out: &mut HashMap<String, LocalTypeDecl<'a>>,
    duplicate_bare: &mut HashSet<String>,
) {
    for item in items {
        let named_decl = match item {
            syn::Item::Struct(s) => Some((
                strip_raw_ident(&s.ident.to_string()).to_owned(),
                LocalTypeDecl::Struct {
                    item: s,
                    source_file: source_file.to_owned(),
                    mod_path: mod_path.clone(),
                },
            )),
            syn::Item::Enum(e) => Some((
                strip_raw_ident(&e.ident.to_string()).to_owned(),
                LocalTypeDecl::Enum {
                    item: e,
                    source_file: source_file.to_owned(),
                    mod_path: mod_path.clone(),
                },
            )),
            syn::Item::Mod(m) => {
                if !has_cfg_test_attr(&m.attrs)
                    && let Some((_, sub_items)) = &m.content
                {
                    mod_path.push(strip_raw_ident(&m.ident.to_string()).to_owned());
                    collect_local_type_decls(
                        sub_items,
                        source_file,
                        mod_path,
                        scoped_out,
                        duplicate_scoped,
                        bare_out,
                        duplicate_bare,
                    );
                    mod_path.pop();
                }
                None
            }
            _ => None,
        };
        if let Some((name, decl)) = named_decl {
            let key = (mod_path.clone(), name.clone());
            if scoped_out.insert(key.clone(), decl.clone()).is_some() {
                duplicate_scoped.insert(key);
            }
            if bare_out.insert(name.clone(), decl).is_some() {
                duplicate_bare.insert(name);
            }
        }
    }
}

fn meta_is_cfg_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|nested| nested.iter().any(meta_is_cfg_test)),
        _ => false,
    }
}

fn has_cfg_test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| meta_is_cfg_test(&meta))
    })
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
        let escaped: Vec<String> = mod_path.iter().map(|s| escape_rust_ident(s)).collect();
        format!("crate::{}::{item_ident}", escaped.join("::"))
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
    let escaped: Vec<String> = resolved.iter().map(|s| escape_rust_ident(s)).collect();
    Some(format!("crate::{}::{item_ident}", escaped.join("::")))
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
