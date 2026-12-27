mod display;
mod remap;
mod union;
mod utility;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use oxc_ast::ast::{
    Declaration, ExportDefaultDeclarationKind, Expression, PropertyKey, Statement,
    TSEnumDeclaration, TSEnumMemberName, TSIndexSignature, TSInterfaceDeclaration, TSLiteral,
    TSNamespaceDeclaration, TSNamespaceDeclarationBody, TSSignature, TSTupleElement, TSTupleType,
    TSType, TSTypeAliasDeclaration, TSTypeName, TSTypeOperatorOperator, TSTypeParameterDeclaration,
    TSTypeParameterInstantiation, TSTypeReference, UnaryOperator,
};
use oxc_span::{GetSpan, Span};

use kelva_kbp::handle_schema_id;
use kelvac_ir::{
    IrEnumSchema, IrStructField, IrStructSchema, IrTupleSchema, IrType, IrUnionSchema, TypeId,
    layout_struct_fields,
};

use crate::diag::FrontendDiagnostic;
use crate::graph::{ImportedBinding, ModuleId, ModuleSource, ParsedModule, resolve_symbol};

#[derive(Clone, Copy)]
pub(super) enum TypeDeclRef<'a> {
    Interface(&'a TSInterfaceDeclaration<'a>),
    TypeAlias(&'a TSTypeAliasDeclaration<'a>),
    Enum(&'a TSEnumDeclaration<'a>),
    Class,
}

type NamedCacheKey = (ModuleId, String, Vec<IrType>);

pub(crate) type SchemaParts = (
    Vec<IrType>,
    Vec<IrStructSchema>,
    Vec<IrEnumSchema>,
    Vec<IrTupleSchema>,
    Vec<IrUnionSchema>,
);

pub(super) enum TryResolve {
    NotApplicable,
    Resolved(IrType),
    Failed,
}

pub(crate) struct SchemaRegistry<'a> {
    sources: &'a [ModuleSource<'a>],
    parsed: &'a [ParsedModule<'a>],
    decls: HashMap<(ModuleId, String), TypeDeclRef<'a>>,
    default_decls: HashMap<ModuleId, (String, TypeDeclRef<'a>)>,
    pub(super) type_pool: RefCell<Vec<IrType>>,
    type_pool_map: RefCell<HashMap<IrType, TypeId>>,
    pub(super) structs: Vec<IrStructSchema>,
    pub(super) enums: Vec<IrEnumSchema>,
    pub(super) tuples: Vec<IrTupleSchema>,
    pub(super) tuple_cache: HashMap<Vec<TypeId>, u16>,
    pub(super) unions: Vec<IrUnionSchema>,
    pub(super) union_cache: HashMap<Vec<TypeId>, u16>,
    named_cache: HashMap<NamedCacheKey, IrType>,
    resolving_aliases: HashSet<NamedCacheKey>,
    type_params_stack: Vec<HashMap<String, IrType>>,
    pub(super) handle_tags: HashMap<u16, String>,
    next_schema_id: u16,
    empty_props_schema_id: Option<u16>,
    inline_counter: u32,
    struct_slot_props: HashMap<u16, Vec<String>>,
    struct_handler_props: HashMap<u16, Vec<String>>,
}

impl<'a> SchemaRegistry<'a> {
    pub(crate) fn new(sources: &'a [ModuleSource<'a>], parsed: &'a [ParsedModule<'a>]) -> Self {
        let mut decls = HashMap::new();
        let mut default_decls = HashMap::new();

        for module in parsed {
            collect_module_decls(
                module.id,
                None,
                &module.program.body,
                &mut decls,
                &mut default_decls,
            );
        }

        Self {
            sources,
            parsed,
            decls,
            default_decls,
            type_pool: RefCell::new(Vec::new()),
            type_pool_map: RefCell::new(HashMap::new()),
            structs: Vec::new(),
            enums: Vec::new(),
            tuples: Vec::new(),
            tuple_cache: HashMap::new(),
            unions: Vec::new(),
            union_cache: HashMap::new(),
            named_cache: HashMap::new(),
            resolving_aliases: HashSet::new(),
            type_params_stack: Vec::new(),
            handle_tags: HashMap::new(),
            next_schema_id: 1,
            empty_props_schema_id: None,
            inline_counter: 0,
            struct_slot_props: HashMap::new(),
            struct_handler_props: HashMap::new(),
        }
    }

    pub(crate) fn into_parts(self) -> SchemaParts {
        (
            self.type_pool.into_inner(),
            self.structs,
            self.enums,
            self.tuples,
            self.unions,
        )
    }

    pub(crate) fn resolve_type_id(&self, id: TypeId) -> Option<IrType> {
        self.type_pool.borrow().get(id.0 as usize).copied()
    }

    pub(crate) fn get_struct(&self, schema_id: u16) -> Option<&IrStructSchema> {
        self.structs.iter().find(|s| s.schema_id == schema_id)
    }

    pub(crate) fn get_struct_slot_props(&self, schema_id: u16) -> &[String] {
        self.struct_slot_props
            .get(&schema_id)
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn get_struct_handler_props(&self, schema_id: u16) -> &[String] {
        self.struct_handler_props
            .get(&schema_id)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn set_struct_special_props(
        &mut self,
        schema_id: u16,
        slot_props: Vec<String>,
        handler_props: Vec<String>,
    ) {
        if !slot_props.is_empty() {
            self.struct_slot_props.insert(schema_id, slot_props);
        }
        if !handler_props.is_empty() {
            self.struct_handler_props.insert(schema_id, handler_props);
        }
    }

    pub(crate) fn create_named_struct_schema(
        &mut self,
        name: String,
        resolved_fields: &[(String, IrType)],
    ) -> Option<u16> {
        if self.next_schema_id == u16::MAX {
            return None;
        }
        let schema_id = self.alloc_schema_id();
        let (fields, byte_size, align) =
            layout_struct_fields(resolved_fields, &self.type_pool.borrow());
        self.structs.push(IrStructSchema {
            schema_id,
            name,
            byte_size,
            align,
            fields,
        });
        Some(schema_id)
    }

    pub(crate) fn merge_async_component_props(
        &mut self,
        module_id: ModuleId,
        comp_name: &str,
        loaded_ts: Option<&'a TSType<'a>>,
        input_ts: Option<&'a TSType<'a>>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> (u16, IrType, HashSet<String>) {
        let loaded_hint = format!("{comp_name}LoadedProps");
        let loaded_sid = if let Some(ts) = loaded_ts {
            match self.resolve_ts_type(module_id, ts, Some(&loaded_hint), diagnostics) {
                Some(IrType::Struct(sid)) => sid,
                Some(other) => {
                    self.push_error(
                        module_id,
                        ts.span(),
                        "E0304",
                        format!(
                            "async component `{comp_name}` loaded props must be an object/interface type, found `{}`",
                            self.display_type(other)
                        ),
                        diagnostics,
                    );
                    self.empty_props_schema()
                }
                None => self.empty_props_schema(),
            }
        } else {
            self.empty_props_schema()
        };

        let is_empty_record = input_ts.is_some_and(is_record_never_type);
        let input_sid = if is_empty_record {
            None
        } else if let Some(ts) = input_ts {
            let input_hint = format!("{comp_name}Args");
            match self.resolve_ts_type(module_id, ts, Some(&input_hint), diagnostics) {
                Some(IrType::Struct(sid)) => Some(sid),
                Some(other) => {
                    self.push_error(
                        module_id,
                        ts.span(),
                        "E0304",
                        format!(
                            "async component `{comp_name}` input props must be an object/interface type, found `{}`",
                            self.display_type(other)
                        ),
                        diagnostics,
                    );
                    None
                }
                None => None,
            }
        } else {
            None
        };

        let Some(in_sid) = input_sid else {
            return (loaded_sid, IrType::Struct(loaded_sid), HashSet::new());
        };
        let input_fields: Vec<(String, IrType)> = self
            .get_struct(in_sid)
            .map_or_default(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty)).collect());
        let input_slots = self.get_struct_slot_props(in_sid).to_vec();
        let input_handlers = self.get_struct_handler_props(in_sid).to_vec();
        let input_names: HashSet<String> = input_fields.iter().map(|(n, _)| n.clone()).collect();

        if input_fields.is_empty() && input_slots.is_empty() && input_handlers.is_empty() {
            return (loaded_sid, IrType::Struct(loaded_sid), input_names);
        }

        let mut merged_fields: Vec<(String, IrType)> = self
            .get_struct(loaded_sid)
            .map_or_default(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty)).collect());
        let mut slot_props = self.get_struct_slot_props(loaded_sid).to_vec();
        let handler_props = {
            let mut hp = self.get_struct_handler_props(loaded_sid).to_vec();
            for h in input_handlers {
                if !hp.contains(&h) {
                    hp.push(h);
                }
            }
            hp
        };

        for s in input_slots {
            if !slot_props.contains(&s) {
                slot_props.push(s);
            }
        }
        let err_span = input_ts
            .or(loaded_ts)
            .map_or(Span::default(), GetSpan::span);
        for (fname, fty) in input_fields {
            if merged_fields.iter().any(|(n, _)| *n == fname) {
                self.push_error(
                    module_id,
                    err_span,
                    "E0304",
                    format!(
                        "async component `{comp_name}` prop `{fname}` cannot be declared in both loaded props and input props"
                    ),
                    diagnostics,
                );
            } else {
                merged_fields.push((fname, fty));
            }
        }

        let Some(merged_sid) =
            self.create_named_struct_schema(format!("{comp_name}Props"), &merged_fields)
        else {
            self.push_error(
                module_id,
                err_span,
                "E0201",
                "schema ID limit exceeded (maximum 65,534 boundary schemas per build)".to_owned(),
                diagnostics,
            );
            return (loaded_sid, IrType::Struct(loaded_sid), input_names);
        };
        self.set_struct_special_props(merged_sid, slot_props, handler_props);
        (merged_sid, IrType::Struct(merged_sid), input_names)
    }

    pub(crate) fn get_enum(&self, schema_id: u16) -> Option<&IrEnumSchema> {
        self.enums.iter().find(|e| e.schema_id == schema_id)
    }

    pub(crate) fn get_tuple(&self, schema_id: u16) -> Option<&IrTupleSchema> {
        self.tuples.iter().find(|t| t.schema_id == schema_id)
    }

    pub(crate) fn get_union(&self, schema_id: u16) -> Option<&IrUnionSchema> {
        self.unions.iter().find(|u| u.schema_id == schema_id)
    }

    pub(crate) fn create_rest_struct_schema(
        &mut self,
        base_sid: u16,
        omitted: &HashSet<String>,
    ) -> Option<u16> {
        let base = self.structs.iter().find(|s| s.schema_id == base_sid)?;
        let base_name = base.name.clone();
        let remaining: Vec<(String, IrType)> = base
            .fields
            .iter()
            .filter(|f| !omitted.contains(&f.name))
            .map(|f| (f.name.clone(), f.ty))
            .collect();
        let slot_props: Vec<String> = self
            .get_struct_slot_props(base_sid)
            .iter()
            .filter(|p| !omitted.contains(*p))
            .cloned()
            .collect();
        let handler_props: Vec<String> = self
            .get_struct_handler_props(base_sid)
            .iter()
            .filter(|p| !omitted.contains(*p))
            .cloned()
            .collect();
        let schema_id = self.alloc_schema_id();
        let (fields, byte_size, align) = layout_struct_fields(&remaining, &self.type_pool.borrow());
        let name = self.next_inline_name(None, &format!("{base_name}Rest"));
        self.set_struct_special_props(schema_id, slot_props, handler_props);
        self.structs.push(IrStructSchema {
            schema_id,
            name,
            byte_size,
            align,
            fields,
        });
        Some(schema_id)
    }

    pub(crate) fn intern_type(&self, ty: IrType) -> TypeId {
        if let Some(&id) = self.type_pool_map.borrow().get(&ty) {
            return id;
        }
        let mut pool = self.type_pool.borrow_mut();
        let id = TypeId(pool.len() as u32);
        pool.push(ty);
        self.type_pool_map.borrow_mut().insert(ty, id);
        id
    }

    pub(crate) fn empty_props_schema(&mut self) -> u16 {
        if let Some(id) = self.empty_props_schema_id {
            return id;
        }
        let schema_id = self.alloc_schema_id();
        self.structs.push(IrStructSchema {
            schema_id,
            name: "EmptyProps".to_owned(),
            byte_size: 0,
            align: 1,
            fields: Vec::new(),
        });
        self.empty_props_schema_id = Some(schema_id);
        schema_id
    }

    pub(super) fn remaining_schema_ids(&self) -> usize {
        usize::from(u16::MAX.saturating_sub(self.next_schema_id))
    }

    pub(super) fn alloc_schema_id(&mut self) -> u16 {
        let id = self.next_schema_id;
        self.next_schema_id = self.next_schema_id.saturating_add(1);
        id
    }

    pub(super) fn next_inline_name(&mut self, hint_name: Option<&str>, prefix: &str) -> String {
        hint_name.map_or_else(
            || {
                let idx = self.inline_counter;
                self.inline_counter += 1;
                format!("{prefix}_{idx}")
            },
            ToOwned::to_owned,
        )
    }

    pub(super) fn try_alloc_schema_id(
        &mut self,
        module_id: ModuleId,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<u16> {
        if self.next_schema_id == u16::MAX {
            self.push_error(
                module_id,
                span,
                "E0201",
                "schema ID limit exceeded (maximum 65,534 boundary schemas per build)".to_owned(),
                diagnostics,
            );
            return None;
        }
        Some(self.alloc_schema_id())
    }

    pub(super) fn push_error(
        &self,
        module_id: ModuleId,
        span: Span,
        code: &str,
        message: String,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let src = &self.sources[module_id.0];
        diagnostics.push(FrontendDiagnostic::from_span(src, span, code, message));
    }

    pub(crate) fn resolve_ts_type(
        &mut self,
        module_id: ModuleId,
        ts_ty: &'a TSType<'a>,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        match ts_ty {
            TSType::TSBooleanKeyword(_) => Some(IrType::Bool),
            TSType::TSNumberKeyword(_) => Some(IrType::F64),
            TSType::TSBigIntKeyword(_) => Some(IrType::I64),
            TSType::TSStringKeyword(_) => Some(IrType::Utf8Str),
            TSType::TSParenthesizedType(paren) => {
                self.resolve_ts_type(module_id, &paren.type_annotation, hint_name, diagnostics)
            }
            TSType::TSTypeOperatorType(op) if op.operator == TSTypeOperatorOperator::Readonly => {
                self.resolve_ts_type(module_id, &op.type_annotation, hint_name, diagnostics)
            }
            TSType::TSArrayType(arr) => {
                let elem = self.resolve_ts_type(module_id, &arr.element_type, None, diagnostics)?;
                let elem_id = self.intern_type(elem);
                Some(IrType::List(elem_id))
            }
            TSType::TSTupleType(tuple) => self.resolve_tuple_type(module_id, tuple, diagnostics),
            TSType::TSTypeReference(tr) => {
                self.resolve_type_reference(module_id, tr, hint_name, diagnostics)
            }
            TSType::TSUnionType(union) => {
                self.resolve_union_type(module_id, &union.types, union.span, hint_name, diagnostics)
            }
            TSType::TSIntersectionType(inter) => self.resolve_intersection_type(
                module_id,
                &inter.types,
                inter.span,
                hint_name,
                diagnostics,
            ),
            TSType::TSTypeLiteral(lit) => {
                match self.try_resolve_index_signature_map(module_id, &lit.members, diagnostics) {
                    TryResolve::Resolved(map_ty) => return Some(map_ty),
                    TryResolve::Failed => return None,
                    TryResolve::NotApplicable => {}
                }
                let name = self.next_inline_name(hint_name, "InlineStruct");
                self.resolve_struct_from_signatures(module_id, &name, &lit.members, diagnostics)
            }
            TSType::TSLiteralType(lit) => match &lit.literal {
                TSLiteral::StringLiteral(_) | TSLiteral::TemplateLiteral(_) => {
                    Some(IrType::Utf8Str)
                }
                TSLiteral::BooleanLiteral(_) => Some(IrType::Bool),
                TSLiteral::NumericLiteral(_) => Some(IrType::F64),
                TSLiteral::UnaryExpression(unary) => {
                    if matches!(unary.argument, Expression::BigIntLiteral(_)) {
                        Some(IrType::I64)
                    } else {
                        Some(IrType::F64)
                    }
                }
                TSLiteral::BigIntLiteral(_) => Some(IrType::I64),
            },
            other => {
                let msg = match other {
                    TSType::TSAnyKeyword(_) => {
                        "unsupported boundary type `any`: Kelva boundary schemas require a closed serializable type"
                    }
                    TSType::TSUnknownKeyword(_) => {
                        "unsupported boundary type `unknown`: Kelva boundary schemas require a closed serializable type"
                    }
                    TSType::TSSymbolKeyword(_) => "unsupported boundary type `symbol`",
                    TSType::TSFunctionType(_) => {
                        "function types are not allowed in Kelva boundary schemas"
                    }
                    TSType::TSConstructorType(_) => {
                        "constructor types are not allowed in Kelva boundary schemas"
                    }
                    TSType::TSObjectKeyword(_) => {
                        "untyped `object` is not allowed in Kelva boundary schemas; define an interface or type alias"
                    }
                    _ => "unsupported TypeScript type in Kelva boundary schema",
                };
                self.push_error(
                    module_id,
                    other.span(),
                    "E0201",
                    msg.to_owned(),
                    diagnostics,
                );
                None
            }
        }
    }

    pub(crate) fn resolve_rpc_return_type(
        &mut self,
        module_id: ModuleId,
        ts_ty: &'a TSType<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        if matches!(
            ts_ty,
            TSType::TSVoidKeyword(_) | TSType::TSUndefinedKeyword(_)
        ) {
            return Some(IrType::Unit);
        }
        if let TSType::TSTypeReference(tr) = ts_ty
            && type_name_ident(&tr.type_name) == Some("Promise")
            && let Some(args) = &tr.type_arguments
            && let Some(first) = args.params.first()
        {
            if matches!(
                first,
                TSType::TSVoidKeyword(_) | TSType::TSUndefinedKeyword(_)
            ) {
                return Some(IrType::Unit);
            }
            return self.resolve_ts_type(module_id, first, None, diagnostics);
        }
        self.resolve_ts_type(module_id, ts_ty, None, diagnostics)
    }

    fn lookup_type_param(&self, name: &str) -> Option<IrType> {
        self.type_params_stack
            .last()
            .and_then(|frame| frame.get(name).copied())
    }

    fn resolve_tuple_type(
        &mut self,
        module_id: ModuleId,
        tuple: &'a TSTupleType<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let mut elements = Vec::with_capacity(tuple.element_types.len());
        for elem in &tuple.element_types {
            let elem_ty = self.resolve_tuple_element(module_id, elem, diagnostics)?;
            elements.push(self.intern_type(elem_ty));
        }

        if let Some(&schema_id) = self.tuple_cache.get(&elements) {
            return Some(IrType::Tuple(schema_id));
        }
        let schema_id = self.try_alloc_schema_id(module_id, tuple.span, diagnostics)?;
        self.tuple_cache.insert(elements.clone(), schema_id);
        self.tuples.push(IrTupleSchema {
            schema_id,
            elements,
        });
        Some(IrType::Tuple(schema_id))
    }

    fn resolve_tuple_element(
        &mut self,
        module_id: ModuleId,
        elem: &'a TSTupleElement<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        match elem {
            TSTupleElement::TSOptionalType(opt) => {
                let inner =
                    self.resolve_ts_type(module_id, &opt.type_annotation, None, diagnostics)?;
                if matches!(inner, IrType::Option(_)) {
                    Some(inner)
                } else {
                    let id = self.intern_type(inner);
                    Some(IrType::Option(id))
                }
            }
            TSTupleElement::TSRestType(rest) => {
                self.push_error(
                    module_id,
                    rest.span,
                    "E0201",
                    "rest elements in tuple types are not supported in Kelva boundary schemas; use an array type".to_owned(),
                    diagnostics,
                );
                None
            }
            TSTupleElement::TSNamedTupleMember(named) => {
                let inner =
                    self.resolve_tuple_element(module_id, &named.element_type, diagnostics)?;
                if named.optional && !matches!(inner, IrType::Option(_)) {
                    let id = self.intern_type(inner);
                    Some(IrType::Option(id))
                } else {
                    Some(inner)
                }
            }
            other => self.resolve_ts_type(module_id, other.to_ts_type(), None, diagnostics),
        }
    }

    fn resolve_type_reference(
        &mut self,
        module_id: ModuleId,
        tr: &'a TSTypeReference<'a>,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let Some(segments) = collect_qualified_name(&tr.type_name) else {
            self.push_error(
                module_id,
                tr.span,
                "E0201",
                "unsupported `this` type in Kelva boundary schema".to_owned(),
                diagnostics,
            );
            return None;
        };

        if segments.len() > 1 {
            return self.resolve_qualified_type_reference(
                module_id,
                module_id,
                &segments,
                tr.type_arguments.as_deref(),
                tr.span,
                hint_name,
                diagnostics,
            );
        }

        let raw_name = segments[0];

        if let Some(bound) = self.lookup_type_param(raw_name) {
            return Some(bound);
        }

        let canonical = self.parsed[module_id.0]
            .kelva_symbol(raw_name)
            .unwrap_or(raw_name);

        match canonical {
            "i32" => return Some(IrType::I32),
            "i64" => return Some(IrType::I64),
            "f64" => return Some(IrType::F64),
            "Date" => return Some(IrType::Timestamp),
            "Uint8Array" => return Some(IrType::Bytes),
            "TrustedHtml" => return Some(IrType::TrustedHtml),
            "Array" | "ReadonlyArray" | "Set" | "ReadonlySet" | "Readonly" | "Partial"
            | "Required" => {
                let Some(arg_ts) = tr.type_arguments.as_ref().and_then(|a| a.params.first()) else {
                    self.push_error(
                        module_id,
                        tr.span,
                        "E0201",
                        format!("`{canonical}` requires one type argument"),
                        diagnostics,
                    );
                    return None;
                };
                return match canonical {
                    "Readonly" => self.resolve_ts_type(module_id, arg_ts, hint_name, diagnostics),
                    "Partial" | "Required" => self.resolve_partial_or_required(
                        module_id,
                        arg_ts,
                        canonical == "Partial",
                        tr.span,
                        hint_name,
                        diagnostics,
                    ),
                    _ => {
                        let elem = self.resolve_ts_type(module_id, arg_ts, None, diagnostics)?;
                        let id = self.intern_type(elem);
                        Some(if matches!(canonical, "Set" | "ReadonlySet") {
                            IrType::Set(id)
                        } else {
                            IrType::List(id)
                        })
                    }
                };
            }
            "Map" | "ReadonlyMap" | "Record" | "Pick" | "Omit" => {
                let args = tr.type_arguments.as_ref();
                let (Some(a0), Some(a1)) = (
                    args.and_then(|a| a.params.first()),
                    args.and_then(|a| a.params.get(1)),
                ) else {
                    self.push_error(
                        module_id,
                        tr.span,
                        "E0201",
                        format!("`{canonical}` requires two type arguments"),
                        diagnostics,
                    );
                    return None;
                };
                return if matches!(canonical, "Pick" | "Omit") {
                    self.resolve_pick_or_omit(
                        module_id,
                        a0,
                        a1,
                        canonical == "Pick",
                        tr.span,
                        hint_name,
                        diagnostics,
                    )
                } else {
                    let k = self.resolve_ts_type(module_id, a0, None, diagnostics)?;
                    let v = self.resolve_ts_type(module_id, a1, None, diagnostics)?;
                    Some(IrType::Map(self.intern_type(k), self.intern_type(v)))
                };
            }
            "ServerHandle" => {
                let args = tr.type_arguments.as_ref();
                let handle_name = args
                    .and_then(|a| a.params.first())
                    .and_then(extract_string_literal_type);
                let Some(handle_name) = handle_name else {
                    self.push_error(
                        module_id,
                        tr.span,
                        "E0201",
                        "`ServerHandle` requires a string literal schema name, e.g. `ServerHandle<\"B2BPolicy\">`".to_owned(),
                        diagnostics,
                    );
                    return None;
                };
                let stateless = if let Some(mode_arg) = args.and_then(|a| a.params.get(1)) {
                    match extract_string_literal_type(mode_arg) {
                        Some("stateless") => true,
                        Some("stateful" | "vault") => false,
                        _ => {
                            self.push_error(
                                module_id,
                                mode_arg.span(),
                                "E0201",
                                "`ServerHandle` mode must be `\"stateless\"`, `\"stateful\"`, or `\"vault\"`"
                                    .to_owned(),
                                diagnostics,
                            );
                            return None;
                        }
                    }
                } else {
                    true
                };

                let schema_id = handle_schema_id(handle_name);
                self.handle_tags
                    .entry(schema_id)
                    .or_insert_with(|| handle_name.to_owned());
                return Some(IrType::ServerHandle {
                    schema_id,
                    stateless,
                });
            }
            "Signal" | "ReadonlySignal" | "ElementRef" => {
                self.push_error(
                    module_id,
                    tr.span,
                    "E0202",
                    format!("`{canonical}<T>` is not allowed in serialized boundary schemas"),
                    diagnostics,
                );
                return None;
            }
            "Function" | "Symbol" | "RegExp" | "Error" | "WeakMap" | "WeakSet" | "Promise" => {
                self.push_error(
                    module_id,
                    tr.span,
                    "E0201",
                    format!("unsupported boundary type `{canonical}`"),
                    diagnostics,
                );
                return None;
            }
            _ => {}
        }

        let Some((target_mod, target_name, decl)) = self.lookup_type_decl(module_id, raw_name)
        else {
            self.push_error(
                module_id,
                tr.span,
                "E0201",
                format!("unknown or unsupported boundary type `{raw_name}`"),
                diagnostics,
            );
            return None;
        };

        self.instantiate_type_decl(
            module_id,
            target_mod,
            &target_name,
            decl,
            tr.type_arguments.as_deref(),
            tr.span,
            hint_name,
            diagnostics,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_qualified_type_reference(
        &mut self,
        call_mod: ModuleId,
        lookup_mod: ModuleId,
        segments: &[&'a str],
        type_args: Option<&'a TSTypeParameterInstantiation<'a>>,
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        if let Some((target_mod, ImportedBinding::Namespace)) =
            self.parsed[lookup_mod.0].local_imports.get(segments[0])
        {
            let target_mod = *target_mod;
            let rest = &segments[1..];
            if rest.len() == 1
                && let Some((decl_mod, decl_name, decl)) =
                    self.lookup_type_decl(target_mod, rest[0])
            {
                return self.instantiate_type_decl(
                    call_mod,
                    decl_mod,
                    &decl_name,
                    decl,
                    type_args,
                    span,
                    hint_name,
                    diagnostics,
                );
            }
            return self.resolve_qualified_type_reference(
                call_mod,
                target_mod,
                rest,
                type_args,
                span,
                hint_name,
                diagnostics,
            );
        }

        let joined = segments.join(".");
        if let Some((target_mod, target_name, decl)) = self.lookup_type_decl(lookup_mod, &joined) {
            return self.instantiate_type_decl(
                call_mod,
                target_mod,
                &target_name,
                decl,
                type_args,
                span,
                hint_name,
                diagnostics,
            );
        }

        let parent_name = segments[..segments.len() - 1].join(".");
        let member_name = segments[segments.len() - 1];
        if let Some((enum_mod, _, TypeDeclRef::Enum(enum_decl))) =
            self.lookup_type_decl(lookup_mod, &parent_name)
        {
            return self.resolve_enum_member(
                call_mod,
                enum_mod,
                enum_decl,
                member_name,
                span,
                diagnostics,
            );
        }

        self.push_error(
            call_mod,
            span,
            "E0201",
            format!("unknown or unsupported qualified boundary type `{joined}`"),
            diagnostics,
        );
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_type_decl(
        &mut self,
        call_mod: ModuleId,
        target_mod: ModuleId,
        target_name: &str,
        decl: TypeDeclRef<'a>,
        type_args: Option<&'a TSTypeParameterInstantiation<'a>>,
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        match decl {
            TypeDeclRef::Class => {
                self.push_error(
                    call_mod,
                    span,
                    "E0201",
                    format!("class `{target_name}` is not allowed in Kelva boundary schemas; use a plain interface"),
                    diagnostics,
                );
                None
            }
            TypeDeclRef::Enum(enum_decl) => {
                let key = (target_mod, target_name.to_owned(), Vec::new());
                if let Some(&cached) = self.named_cache.get(&key) {
                    return Some(cached);
                }
                let ty =
                    self.resolve_enum_decl(call_mod, target_mod, enum_decl, span, diagnostics)?;
                self.named_cache.insert(key, ty);
                Some(ty)
            }
            TypeDeclRef::Interface(iface) => {
                let (resolved_args, bound_env) = self.bind_type_parameters(
                    call_mod,
                    target_mod,
                    iface.type_parameters.as_deref(),
                    type_args,
                    target_name,
                    span,
                    diagnostics,
                )?;
                let key = (target_mod, target_name.to_owned(), resolved_args.clone());
                if let Some(&cached) = self.named_cache.get(&key) {
                    return Some(cached);
                }

                if iface.extends.is_empty()
                    && iface.body.body.len() == 1
                    && matches!(iface.body.body[0], TSSignature::TSIndexSignature(_))
                {
                    self.type_params_stack.push(bound_env);
                    let map_res = self.try_resolve_index_signature_map(
                        target_mod,
                        &iface.body.body,
                        diagnostics,
                    );
                    self.type_params_stack.pop();
                    let TryResolve::Resolved(map_ty) = map_res else {
                        return None;
                    };
                    self.named_cache.insert(key, map_ty);
                    return Some(map_ty);
                }

                let schema_id = self.try_alloc_schema_id(call_mod, span, diagnostics)?;
                let ir_ty = IrType::Struct(schema_id);
                self.named_cache.insert(key.clone(), ir_ty);
                self.type_params_stack.push(bound_env);
                let mut slot_props = Vec::new();
                let mut handler_props = Vec::new();
                let built = self.build_struct_fields_from_interface(
                    target_mod,
                    iface,
                    &mut slot_props,
                    &mut handler_props,
                    diagnostics,
                );
                self.type_params_stack.pop();
                let Some((fields, byte_size, align)) = built else {
                    self.named_cache.remove(&key);
                    return None;
                };
                self.set_struct_special_props(schema_id, slot_props, handler_props);
                let struct_name = if resolved_args.is_empty() {
                    target_name.to_owned()
                } else {
                    self.mangle_generic_name(target_name, &resolved_args)
                };
                self.structs.push(IrStructSchema {
                    schema_id,
                    name: struct_name,
                    byte_size,
                    align,
                    fields,
                });
                Some(ir_ty)
            }
            TypeDeclRef::TypeAlias(alias) => {
                let (resolved_args, bound_env) = self.bind_type_parameters(
                    call_mod,
                    target_mod,
                    alias.type_parameters.as_deref(),
                    type_args,
                    target_name,
                    span,
                    diagnostics,
                )?;
                let key = (target_mod, target_name.to_owned(), resolved_args.clone());
                if let Some(&cached) = self.named_cache.get(&key) {
                    return Some(cached);
                }
                if !self.resolving_aliases.insert(key.clone()) {
                    self.push_error(
                        call_mod,
                        span,
                        "E0201",
                        format!("cyclic type alias `{target_name}` is not supported; use an interface for recursive structures"),
                        diagnostics,
                    );
                    return None;
                }
                let mangled;
                let effective_hint = if let Some(h) = hint_name {
                    h
                } else if resolved_args.is_empty() {
                    target_name
                } else {
                    mangled = self.mangle_generic_name(target_name, &resolved_args);
                    mangled.as_str()
                };
                self.type_params_stack.push(bound_env);
                let resolved = self.resolve_ts_type(
                    target_mod,
                    &alias.type_annotation,
                    Some(effective_hint),
                    diagnostics,
                );
                self.type_params_stack.pop();
                self.resolving_aliases.remove(&key);
                if let Some(ty) = resolved {
                    self.named_cache.insert(key, ty);
                }
                resolved
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_type_parameters(
        &mut self,
        call_mod: ModuleId,
        decl_mod: ModuleId,
        type_params: Option<&'a TSTypeParameterDeclaration<'a>>,
        type_args: Option<&'a TSTypeParameterInstantiation<'a>>,
        decl_name: &str,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<(Vec<IrType>, HashMap<String, IrType>)> {
        let Some(tp_decl) = type_params else {
            return Some((Vec::new(), HashMap::new()));
        };
        if tp_decl.params.is_empty() {
            return Some((Vec::new(), HashMap::new()));
        }
        let provided = type_args.map_or(&[][..], |a| a.params.as_slice());
        let mut resolved_args = Vec::with_capacity(tp_decl.params.len());
        let mut bound_env = HashMap::with_capacity(tp_decl.params.len());

        for (idx, param) in tp_decl.params.iter().enumerate() {
            let arg_ty = if let Some(arg_ts) = provided.get(idx) {
                self.resolve_ts_type(call_mod, arg_ts, None, diagnostics)?
            } else if let Some(default_ts) = &param.default {
                self.type_params_stack.push(bound_env.clone());
                let res = self.resolve_ts_type(decl_mod, default_ts, None, diagnostics);
                self.type_params_stack.pop();
                res?
            } else {
                let required = tp_decl
                    .params
                    .iter()
                    .filter(|p| p.default.is_none())
                    .count();
                self.push_error(
                    call_mod,
                    span,
                    "E0201",
                    format!(
                        "generic type `{decl_name}` requires at least {required} type argument(s), got {}",
                        provided.len()
                    ),
                    diagnostics,
                );
                return None;
            };
            bound_env.insert(param.name.name.as_str().to_owned(), arg_ty);
            resolved_args.push(arg_ty);
        }

        Some((resolved_args, bound_env))
    }

    fn mangle_generic_name(&self, base: &str, args: &[IrType]) -> String {
        let mut out = base.to_owned();
        for &arg in args {
            out.push('_');
            out.push_str(&self.short_type_tag(arg));
        }
        out
    }

    fn short_type_tag(&self, ty: IrType) -> String {
        match ty {
            IrType::Unit => "Void".to_owned(),
            IrType::Bool => "Bool".to_owned(),
            IrType::I32 => "I32".to_owned(),
            IrType::I64 => "I64".to_owned(),
            IrType::F64 => "F64".to_owned(),
            IrType::Utf8Str => "Str".to_owned(),
            IrType::TrustedHtml => "Html".to_owned(),
            IrType::Bytes => "Bytes".to_owned(),
            IrType::Timestamp => "Date".to_owned(),
            IrType::Option(id) => format!(
                "Opt{}",
                self.resolve_type_id(id)
                    .map_or_else(|| "T".to_owned(), |t| self.short_type_tag(t))
            ),
            IrType::List(id) => format!(
                "List{}",
                self.resolve_type_id(id)
                    .map_or_else(|| "T".to_owned(), |t| self.short_type_tag(t))
            ),
            IrType::Set(id) => format!(
                "Set{}",
                self.resolve_type_id(id)
                    .map_or_else(|| "T".to_owned(), |t| self.short_type_tag(t))
            ),
            IrType::Map(_, _) => "Map".to_owned(),
            IrType::Tuple(sid) => format!("Tuple{sid}"),
            IrType::Union(sid) => format!("Union{sid}"),
            IrType::Struct(sid) => self
                .get_struct(sid)
                .map_or_else(|| format!("S{sid}"), |s| s.name.clone()),
            IrType::TaggedEnum(sid) => self
                .enums
                .iter()
                .find(|e| e.schema_id == sid)
                .map_or_else(|| format!("E{sid}"), |e| e.name.clone()),
            IrType::ServerHandle { schema_id, .. } => format!("Handle{schema_id}"),
        }
    }

    fn resolve_enum_decl(
        &mut self,
        call_mod: ModuleId,
        enum_mod: ModuleId,
        enum_decl: &'a TSEnumDeclaration<'a>,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        if enum_decl.body.members.is_empty() {
            self.push_error(
                call_mod,
                span,
                "E0201",
                format!(
                    "empty enum `{}` is not supported in Kelva boundary schemas",
                    enum_decl.id.name
                ),
                diagnostics,
            );
            return None;
        }

        let mut has_str = false;
        let mut has_num = false;
        for member in &enum_decl.body.members {
            match classify_enum_initializer(member.initializer.as_ref()) {
                Some(EnumMemberKind::String) => has_str = true,
                Some(EnumMemberKind::Number) => has_num = true,
                None => {
                    self.push_error(
                        enum_mod,
                        member.span,
                        "E0201",
                        format!(
                            "computed enum initializer in `{}` is not supported in Kelva boundary schemas",
                            enum_decl.id.name
                        ),
                        diagnostics,
                    );
                    return None;
                }
            }
        }

        match (has_str, has_num) {
            (true, false) => Some(IrType::Utf8Str),
            (false, true) => Some(IrType::F64),
            (true, true) => {
                let f64_id = self.intern_type(IrType::F64);
                let str_id = self.intern_type(IrType::Utf8Str);
                self.intern_union(
                    call_mod,
                    vec![f64_id, str_id],
                    Some(enum_decl.id.name.as_str()),
                    span,
                    diagnostics,
                )
            }
            (false, false) => None,
        }
    }

    fn resolve_enum_member(
        &self,
        call_mod: ModuleId,
        enum_mod: ModuleId,
        enum_decl: &'a TSEnumDeclaration<'a>,
        member_name: &str,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let Some(member) = enum_decl
            .body
            .members
            .iter()
            .find(|m| enum_member_name(&m.id).as_deref() == Some(member_name))
        else {
            self.push_error(
                call_mod,
                span,
                "E0201",
                format!("enum `{}` has no member `{member_name}`", enum_decl.id.name),
                diagnostics,
            );
            return None;
        };

        match classify_enum_initializer(member.initializer.as_ref()) {
            Some(EnumMemberKind::String) => Some(IrType::Utf8Str),
            Some(EnumMemberKind::Number) => Some(IrType::F64),
            None => {
                self.push_error(
                    enum_mod,
                    member.span,
                    "E0201",
                    format!(
                        "computed enum initializer `{}.{member_name}` is not supported in Kelva boundary schemas",
                        enum_decl.id.name
                    ),
                    diagnostics,
                );
                None
            }
        }
    }

    pub(super) fn build_struct_from_resolved_fields(
        &mut self,
        module_id: ModuleId,
        name: String,
        resolved_fields: &[(String, IrType)],
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let schema_id = self.try_alloc_schema_id(module_id, span, diagnostics)?;
        let (fields, byte_size, align) =
            layout_struct_fields(resolved_fields, &self.type_pool.borrow());
        self.structs.push(IrStructSchema {
            schema_id,
            name,
            byte_size,
            align,
            fields,
        });
        Some(IrType::Struct(schema_id))
    }

    fn try_resolve_index_signature_map(
        &mut self,
        module_id: ModuleId,
        members: &'a [TSSignature<'a>],
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> TryResolve {
        let mut index_sigs: Vec<&'a TSIndexSignature<'a>> = Vec::new();
        let mut has_other = false;
        for sig in members {
            match sig {
                TSSignature::TSIndexSignature(idx_sig) => index_sigs.push(idx_sig.as_ref()),
                _ => has_other = true,
            }
        }
        if index_sigs.is_empty() {
            return TryResolve::NotApplicable;
        }
        if has_other || index_sigs.len() > 1 {
            self.push_error(
                module_id,
                index_sigs[0].span,
                "E0201",
                "mixing fixed properties with index signatures is not supported in Kelva boundary schemas; use `Record<K, V>` or `Map<K, V>`".to_owned(),
                diagnostics,
            );
            return TryResolve::Failed;
        }
        let idx_sig = index_sigs[0];
        let Some(key_ty) = self.resolve_ts_type(
            module_id,
            &idx_sig.parameter.type_annotation.type_annotation,
            None,
            diagnostics,
        ) else {
            return TryResolve::Failed;
        };
        let Some(val_ty) = self.resolve_ts_type(
            module_id,
            &idx_sig.type_annotation.type_annotation,
            None,
            diagnostics,
        ) else {
            return TryResolve::Failed;
        };
        let k_id = self.intern_type(key_ty);
        let v_id = self.intern_type(val_ty);
        TryResolve::Resolved(IrType::Map(k_id, v_id))
    }

    fn resolve_struct_from_signatures(
        &mut self,
        module_id: ModuleId,
        name: &str,
        members: &'a [TSSignature<'a>],
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let all_props = self.collect_named_properties(
            module_id,
            members,
            "methods, index signatures, and call signatures are not allowed in boundary schemas",
            diagnostics,
        )?;

        let span = members.first().map_or(Span::new(0, 0), GetSpan::span);
        let schema_id = self.try_alloc_schema_id(module_id, span, diagnostics)?;
        let mut slot_props = Vec::new();
        let mut handler_props = Vec::new();
        let data_props: Vec<_> = all_props
            .into_iter()
            .filter(|(_, key_name, prop)| {
                if let Some(ann) = &prop.type_annotation {
                    if is_jsx_slot_type(&ann.type_annotation) {
                        if !slot_props.contains(key_name) {
                            slot_props.push(key_name.clone());
                        }
                        return false;
                    }
                    if is_handler_prop_type(&ann.type_annotation) {
                        if !handler_props.contains(key_name) {
                            handler_props.push(key_name.clone());
                        }
                        return false;
                    }
                }
                true
            })
            .collect();
        let (fields, byte_size, align) =
            self.resolve_properties_to_layout(&data_props, diagnostics)?;
        if !slot_props.is_empty() {
            self.struct_slot_props.insert(schema_id, slot_props);
        }
        if !handler_props.is_empty() {
            self.struct_handler_props.insert(schema_id, handler_props);
        }
        self.structs.push(IrStructSchema {
            schema_id,
            name: name.to_owned(),
            byte_size,
            align,
            fields,
        });
        Some(IrType::Struct(schema_id))
    }

    fn build_struct_fields_from_interface(
        &mut self,
        module_id: ModuleId,
        iface: &'a TSInterfaceDeclaration<'a>,
        slot_props: &mut Vec<String>,
        handler_props: &mut Vec<String>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<(Vec<IrStructField>, u32, u32)> {
        let mut resolved_fields: Vec<(String, IrType)> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();

        for heritage in &iface.extends {
            let Some(segments) = collect_qualified_name(&heritage.type_name) else {
                self.push_error(
                    module_id,
                    heritage.span,
                    "E0201",
                    "unsupported interface heritage in boundary schema".to_owned(),
                    diagnostics,
                );
                return None;
            };
            let base_ty = if segments.len() == 1 {
                let base_name = segments[0];
                let Some((base_mod, target_name, decl)) =
                    self.lookup_type_decl(module_id, base_name)
                else {
                    self.push_error(
                        module_id,
                        heritage.span,
                        "E0201",
                        format!("cannot resolve base interface `{base_name}`"),
                        diagnostics,
                    );
                    return None;
                };
                self.instantiate_type_decl(
                    module_id,
                    base_mod,
                    &target_name,
                    decl,
                    heritage.type_arguments.as_deref(),
                    heritage.span,
                    None,
                    diagnostics,
                )?
            } else {
                self.resolve_qualified_type_reference(
                    module_id,
                    module_id,
                    &segments,
                    heritage.type_arguments.as_deref(),
                    heritage.span,
                    None,
                    diagnostics,
                )?
            };
            let IrType::Struct(base_sid) = base_ty else {
                self.push_error(
                    module_id,
                    heritage.span,
                    "E0201",
                    "base interface must resolve to a struct schema".to_owned(),
                    diagnostics,
                );
                return None;
            };
            let Some(base_schema) = self.get_struct(base_sid).cloned() else {
                self.push_error(
                    module_id,
                    heritage.span,
                    "E0201",
                    format!(
                        "cyclic interface inheritance involving `{}` is not supported in Kelva boundary schemas",
                        iface.id.name
                    ),
                    diagnostics,
                );
                return None;
            };
            for slot in self.get_struct_slot_props(base_sid) {
                if !slot_props.contains(slot) {
                    slot_props.push(slot.clone());
                }
            }
            for handler in self.get_struct_handler_props(base_sid) {
                if !handler_props.contains(handler) {
                    handler_props.push(handler.clone());
                }
            }
            for field in base_schema.fields {
                if let Some(&idx) = seen.get(&field.name) {
                    resolved_fields[idx] = (field.name, field.ty);
                } else {
                    seen.insert(field.name.clone(), resolved_fields.len());
                    resolved_fields.push((field.name, field.ty));
                }
            }
        }

        let own_props = self.collect_named_properties(
            module_id,
            &iface.body.body,
            "methods, index signatures, and call signatures are not allowed in boundary interfaces",
            diagnostics,
        )?;

        for (prop_mod, key_name, prop) in own_props {
            let Some(ann) = &prop.type_annotation else {
                self.push_error(
                    prop_mod,
                    prop.span,
                    "E0201",
                    format!("property `{key_name}` must have an explicit type annotation"),
                    diagnostics,
                );
                return None;
            };
            if is_jsx_slot_type(&ann.type_annotation) {
                if !slot_props.contains(&key_name) {
                    slot_props.push(key_name);
                }
                continue;
            }
            if is_handler_prop_type(&ann.type_annotation) {
                if !handler_props.contains(&key_name) {
                    handler_props.push(key_name);
                }
                continue;
            }
            let mut ty =
                self.resolve_ts_type(prop_mod, &ann.type_annotation, Some(&key_name), diagnostics)?;
            if prop.optional && !matches!(ty, IrType::Option(_)) {
                let inner_id = self.intern_type(ty);
                ty = IrType::Option(inner_id);
            }
            if let Some(&idx) = seen.get(&key_name) {
                resolved_fields[idx] = (key_name, ty);
            } else {
                seen.insert(key_name.clone(), resolved_fields.len());
                resolved_fields.push((key_name, ty));
            }
        }

        Some(layout_struct_fields(
            &resolved_fields,
            &self.type_pool.borrow(),
        ))
    }

    pub(super) fn lookup_type_decl(
        &self,
        module_id: ModuleId,
        name: &str,
    ) -> Option<(ModuleId, String, TypeDeclRef<'a>)> {
        resolve_symbol(
            self.parsed,
            module_id,
            name,
            |mod_id, sym| {
                self.decls
                    .get(&(mod_id, sym.to_owned()))
                    .map(|&decl| (mod_id, sym.to_owned(), decl))
            },
            |mod_id| {
                self.default_decls
                    .get(&mod_id)
                    .map(|(def_name, decl)| (mod_id, def_name.clone(), *decl))
            },
        )
    }
}

fn is_record_never_type(ts_ty: &TSType<'_>) -> bool {
    match ts_ty {
        TSType::TSParenthesizedType(p) => is_record_never_type(&p.type_annotation),
        TSType::TSTypeReference(tr) => {
            type_name_ident(&tr.type_name) == Some("Record")
                && tr
                    .type_arguments
                    .as_ref()
                    .and_then(|a| a.params.get(1))
                    .is_some_and(|v| matches!(v, TSType::TSNeverKeyword(_)))
        }
        _ => false,
    }
}

pub(crate) fn is_handler_prop_type(ts_ty: &TSType<'_>) -> bool {
    match ts_ty {
        TSType::TSParenthesizedType(p) => is_handler_prop_type(&p.type_annotation),
        TSType::TSTypeOperatorType(op) if op.operator == TSTypeOperatorOperator::Readonly => {
            is_handler_prop_type(&op.type_annotation)
        }
        TSType::TSFunctionType(_) => true,
        TSType::TSTypeReference(tr) => {
            type_name_ident(&tr.type_name).is_some_and(|n| matches!(n, "Function" | "LazyHandler"))
        }
        TSType::TSUnionType(u) => {
            let mut has_fn = false;
            for member in &u.types {
                match member {
                    TSType::TSNullKeyword(_) | TSType::TSUndefinedKeyword(_) => {}
                    other if is_handler_prop_type(other) => has_fn = true,
                    _ => return false,
                }
            }
            has_fn
        }
        _ => false,
    }
}

pub(crate) fn is_jsx_slot_type(ts_ty: &TSType<'_>) -> bool {
    match ts_ty {
        TSType::TSParenthesizedType(p) => is_jsx_slot_type(&p.type_annotation),
        TSType::TSTypeOperatorType(op) if op.operator == TSTypeOperatorOperator::Readonly => {
            is_jsx_slot_type(&op.type_annotation)
        }
        TSType::TSTypeReference(tr) => {
            if let Some(segments) = collect_qualified_name(&tr.type_name) {
                matches!(
                    segments.as_slice(),
                    ["KelvaNode" | "ReactNode" | "VNode" | "Children"]
                        | ["JSX", "Element" | "Children"]
                        | ["React", "ReactNode" | "ReactElement"]
                )
            } else {
                false
            }
        }
        TSType::TSUnionType(u) => {
            let mut has_jsx = false;
            for member in &u.types {
                match member {
                    TSType::TSNullKeyword(_) | TSType::TSUndefinedKeyword(_) => {}
                    other if is_jsx_slot_type(other) => has_jsx = true,
                    _ => return false,
                }
            }
            has_jsx
        }
        _ => false,
    }
}

pub(crate) fn unwrap_export_decl<'a>(stmt: &'a Statement<'a>) -> Option<&'a Declaration<'a>> {
    match stmt {
        Statement::ExportDeclaration(export) => Some(&export.declaration),
        other => other.as_declaration(),
    }
}

pub(crate) fn type_name_ident<'a>(type_name: &'a TSTypeName<'a>) -> Option<&'a str> {
    match type_name {
        TSTypeName::IdentifierReference(id) => Some(id.name.as_str()),
        TSTypeName::QualifiedName(_) | TSTypeName::ThisExpression(_) => None,
    }
}

pub(super) fn extract_string_literal_type<'a>(ts_ty: &'a TSType<'a>) -> Option<&'a str> {
    match ts_ty {
        TSType::TSLiteralType(lit) => match &lit.literal {
            TSLiteral::StringLiteral(s) => s.value.as_str(),
            _ => None,
        },
        TSType::TSParenthesizedType(p) => extract_string_literal_type(&p.type_annotation),
        _ => None,
    }
}

pub(crate) fn property_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.as_str().to_owned()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str().map(ToOwned::to_owned),
        _ => None,
    }
}

pub(crate) fn pascal_case(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capitalize = true;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if capitalize {
                out.push(ch.to_ascii_uppercase());
                capitalize = false;
            } else {
                out.push(ch);
            }
        } else {
            capitalize = true;
        }
    }
    if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

fn qualify_decl_name(prefix: Option<&str>, name: &str) -> String {
    match prefix {
        Some(p) => format!("{p}.{name}"),
        None => name.to_owned(),
    }
}

fn collect_module_decls<'a>(
    module_id: ModuleId,
    prefix: Option<&str>,
    stmts: &'a [Statement<'a>],
    decls: &mut HashMap<(ModuleId, String), TypeDeclRef<'a>>,
    default_decls: &mut HashMap<ModuleId, (String, TypeDeclRef<'a>)>,
) {
    for stmt in stmts {
        if let Some(decl) = unwrap_export_decl(stmt) {
            match decl {
                Declaration::TSInterfaceDeclaration(d) => {
                    decls.insert(
                        (module_id, qualify_decl_name(prefix, d.id.name.as_str())),
                        TypeDeclRef::Interface(d),
                    );
                }
                Declaration::TSTypeAliasDeclaration(d) => {
                    decls.insert(
                        (module_id, qualify_decl_name(prefix, d.id.name.as_str())),
                        TypeDeclRef::TypeAlias(d),
                    );
                }
                Declaration::TSEnumDeclaration(d) => {
                    decls.insert(
                        (module_id, qualify_decl_name(prefix, d.id.name.as_str())),
                        TypeDeclRef::Enum(d),
                    );
                }
                Declaration::ClassDeclaration(d) => {
                    if let Some(id) = &d.id {
                        decls.insert(
                            (module_id, qualify_decl_name(prefix, id.name.as_str())),
                            TypeDeclRef::Class,
                        );
                    }
                }
                Declaration::TSNamespaceDeclaration(d) => {
                    collect_ts_namespace_decls(module_id, prefix, d, decls, default_decls);
                }
                _ => {}
            }
        } else if prefix.is_none()
            && let Statement::ExportDefaultDeclaration(export) = stmt
        {
            match &export.declaration {
                ExportDefaultDeclarationKind::TSInterfaceDeclaration(d) => {
                    let name = d.id.name.as_str().to_owned();
                    decls.insert((module_id, name.clone()), TypeDeclRef::Interface(d));
                    default_decls.insert(module_id, (name, TypeDeclRef::Interface(d)));
                }
                ExportDefaultDeclarationKind::ClassDeclaration(d) => {
                    let name =
                        d.id.as_ref()
                            .map_or_else(|| "default".to_owned(), |id| id.name.as_str().to_owned());
                    decls.insert((module_id, name.clone()), TypeDeclRef::Class);
                    default_decls.insert(module_id, (name, TypeDeclRef::Class));
                }
                _ => {}
            }
        }
    }
}

fn collect_ts_namespace_decls<'a>(
    module_id: ModuleId,
    prefix: Option<&str>,
    ns: &'a TSNamespaceDeclaration<'a>,
    decls: &mut HashMap<(ModuleId, String), TypeDeclRef<'a>>,
    default_decls: &mut HashMap<ModuleId, (String, TypeDeclRef<'a>)>,
) {
    let next_prefix = qualify_decl_name(prefix, ns.id.name.as_str());
    match &ns.body {
        TSNamespaceDeclarationBody::TSModuleBlock(block) => {
            collect_module_decls(
                module_id,
                Some(&next_prefix),
                &block.body,
                decls,
                default_decls,
            );
        }
        TSNamespaceDeclarationBody::TSNamespaceDeclaration(inner) => {
            collect_ts_namespace_decls(module_id, Some(&next_prefix), inner, decls, default_decls);
        }
    }
}

fn collect_qualified_name<'a>(type_name: &'a TSTypeName<'a>) -> Option<Vec<&'a str>> {
    let mut out = Vec::new();
    collect_qualified_name_into(type_name, &mut out)?;
    Some(out)
}

fn collect_qualified_name_into<'a>(
    type_name: &'a TSTypeName<'a>,
    out: &mut Vec<&'a str>,
) -> Option<()> {
    match type_name {
        TSTypeName::IdentifierReference(id) => {
            out.push(id.name.as_str());
            Some(())
        }
        TSTypeName::QualifiedName(qn) => {
            collect_qualified_name_into(&qn.left, out)?;
            out.push(qn.right.name.as_str());
            Some(())
        }
        TSTypeName::ThisExpression(_) => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnumMemberKind {
    String,
    Number,
}

fn classify_enum_initializer(init: Option<&Expression<'_>>) -> Option<EnumMemberKind> {
    let Some(expr) = init else {
        return Some(EnumMemberKind::Number);
    };
    match expr {
        Expression::StringLiteral(_) => Some(EnumMemberKind::String),
        Expression::TemplateLiteral(tpl) if tpl.expressions.is_empty() => {
            Some(EnumMemberKind::String)
        }
        Expression::NumericLiteral(_) => Some(EnumMemberKind::Number),
        Expression::UnaryExpression(u)
            if matches!(
                u.operator,
                UnaryOperator::UnaryNegation | UnaryOperator::UnaryPlus | UnaryOperator::BitwiseNot
            ) && classify_enum_initializer(Some(&u.argument))
                == Some(EnumMemberKind::Number) =>
        {
            Some(EnumMemberKind::Number)
        }
        Expression::BinaryExpression(b)
            if classify_enum_initializer(Some(&b.left)) == Some(EnumMemberKind::Number)
                && classify_enum_initializer(Some(&b.right)) == Some(EnumMemberKind::Number) =>
        {
            Some(EnumMemberKind::Number)
        }
        Expression::ParenthesizedExpression(p) => classify_enum_initializer(Some(&p.expression)),
        _ => None,
    }
}

fn enum_member_name(name: &TSEnumMemberName<'_>) -> Option<String> {
    match name {
        TSEnumMemberName::Identifier(id) => Some(id.name.as_str().to_owned()),
        TSEnumMemberName::String(s) | TSEnumMemberName::ComputedString(s) => {
            s.value.as_str().map(ToOwned::to_owned)
        }
        TSEnumMemberName::ComputedTemplateString(t) => t
            .single_quasi()
            .and_then(|q| q.as_str().map(ToOwned::to_owned)),
    }
}

pub(super) fn flatten_intersection_members<'a>(
    members: &'a [TSType<'a>],
    out: &mut Vec<&'a TSType<'a>>,
) {
    for member in members {
        match member {
            TSType::TSParenthesizedType(p) => {
                flatten_intersection_members(std::slice::from_ref(&p.type_annotation), out);
            }
            TSType::TSIntersectionType(inner) => {
                flatten_intersection_members(&inner.types, out);
            }
            other => out.push(other),
        }
    }
}
