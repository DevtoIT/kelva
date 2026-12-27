use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::BuildHasher;

use kelvac_ir::{
    IrEnumSchema, IrStructField, IrStructSchema, IrType, IrUnionSchema, PureFnId, SsrIrModule,
};
use serde::{Deserialize, Serialize};

use crate::abi::CyclicFields;
use crate::writer::CodeWriter;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustNameTable {
    pub struct_names: BTreeMap<u16, String>,
    pub struct_snake: BTreeMap<u16, String>,
    pub struct_fields: BTreeMap<u16, Vec<String>>,
    pub enum_names: BTreeMap<u16, String>,
    pub enum_snake: BTreeMap<u16, String>,
    pub enum_variants: BTreeMap<u16, Vec<String>>,
    pub enum_variant_fields: BTreeMap<u16, Vec<Vec<String>>>,
    pub union_names: BTreeMap<u16, String>,
    pub union_snake: BTreeMap<u16, String>,
    pub union_variants: BTreeMap<u16, Vec<String>>,
    pub fn_names: BTreeMap<PureFnId, String>,
    pub comp_snake: Vec<String>,
}

impl RustNameTable {
    pub fn new(ir: &SsrIrModule) -> Self {
        let mut used_type_names = HashSet::new();
        let mut used_encoder_names = HashSet::new();
        let mut struct_names = BTreeMap::new();
        let mut struct_snake = BTreeMap::new();
        let mut struct_fields = BTreeMap::new();

        for s in &ir.structs {
            let base = to_pascal_ident(&s.name, "Struct");
            let ty_name = claim_unique(&mut used_type_names, base, s.schema_id);
            let snake_base = to_snake_raw(&s.name, "struct");
            let snake = claim_unique(&mut used_encoder_names, snake_base, s.schema_id);

            let fnames = collect_field_names(&s.fields);

            struct_names.insert(s.schema_id, ty_name);
            struct_snake.insert(s.schema_id, snake);
            struct_fields.insert(s.schema_id, fnames);
        }

        let mut enum_names = BTreeMap::new();
        let mut enum_snake = BTreeMap::new();
        let mut enum_variants = BTreeMap::new();
        let mut enum_variant_fields = BTreeMap::new();

        for e in &ir.enums {
            let base = to_pascal_ident(&e.name, "Enum");
            let ty_name = claim_unique(&mut used_type_names, base, e.schema_id);
            let snake_base = to_snake_raw(&e.name, "enum");
            let snake = claim_unique(&mut used_encoder_names, snake_base, e.schema_id);

            let mut used_variants = HashSet::new();
            let mut vnames = Vec::with_capacity(e.variants.len());
            let mut all_vfnames = Vec::with_capacity(e.variants.len());
            for (v_idx, variant) in e.variants.iter().enumerate() {
                let vbase = to_pascal_ident(&variant.name, "Variant");
                vnames.push(claim_unique(&mut used_variants, vbase, v_idx));
                all_vfnames.push(collect_field_names(&variant.fields));
            }

            enum_names.insert(e.schema_id, ty_name);
            enum_snake.insert(e.schema_id, snake);
            enum_variants.insert(e.schema_id, vnames);
            enum_variant_fields.insert(e.schema_id, all_vfnames);
        }

        let mut union_names = BTreeMap::new();
        let mut union_snake = BTreeMap::new();
        let mut union_variants = BTreeMap::new();

        for u in &ir.unions {
            let base = to_pascal_ident(&u.name, "Union");
            let ty_name = claim_unique(&mut used_type_names, base, u.schema_id);
            let snake_base = to_snake_raw(&u.name, "union");
            let snake = claim_unique(&mut used_encoder_names, snake_base, u.schema_id);

            let mut used_variants = HashSet::new();
            let mut vnames = Vec::with_capacity(u.variants.len());
            for (v_idx, &tid) in u.variants.iter().enumerate() {
                let raw_base = match ir.resolve_type(tid) {
                    Some(IrType::Unit) => "Unit".to_owned(),
                    Some(IrType::Bool) => "Bool".to_owned(),
                    Some(IrType::I32) => "I32".to_owned(),
                    Some(IrType::I64) => "I64".to_owned(),
                    Some(IrType::F64) => "F64".to_owned(),
                    Some(IrType::Utf8Str) => "Str".to_owned(),
                    Some(IrType::TrustedHtml) => "TrustedHtml".to_owned(),
                    Some(IrType::Bytes) => "Bytes".to_owned(),
                    Some(IrType::Timestamp) => "Timestamp".to_owned(),
                    Some(IrType::Option(_)) => "Option".to_owned(),
                    Some(IrType::List(_)) => "List".to_owned(),
                    Some(IrType::Map(_, _)) => "Map".to_owned(),
                    Some(IrType::Set(_)) => "Set".to_owned(),
                    Some(IrType::Tuple(_)) => "Tuple".to_owned(),
                    Some(IrType::Union(_)) => "Union".to_owned(),
                    Some(IrType::Struct(sid)) => struct_names
                        .get(&sid)
                        .cloned()
                        .unwrap_or_else(|| "Struct".to_owned()),
                    Some(IrType::TaggedEnum(sid)) => enum_names
                        .get(&sid)
                        .cloned()
                        .unwrap_or_else(|| "Enum".to_owned()),
                    Some(IrType::ServerHandle { .. }) => "Handle".to_owned(),
                    None => "Variant".to_owned(),
                };
                let vname = claim_unique(&mut used_variants, raw_base, v_idx);
                vnames.push(vname);
            }

            union_names.insert(u.schema_id, ty_name);
            union_snake.insert(u.schema_id, snake);
            union_variants.insert(u.schema_id, vnames);
        }

        let mut used_fn_names = HashSet::new();
        let mut fn_names = BTreeMap::new();
        for f in &ir.functions {
            let raw = to_snake_raw(&f.name, "pure_fn");
            let unique = claim_unique(&mut used_fn_names, raw, f.id.0);
            fn_names.insert(f.id, escape_rust_ident(&unique));
        }

        let mut used_comp_names = HashSet::new();
        let mut comp_snake = Vec::with_capacity(ir.components.len());
        for (idx, comp) in ir.components.iter().enumerate() {
            let raw = to_snake_raw(&comp.name, "component");
            let unique = claim_unique(&mut used_comp_names, raw, idx);
            comp_snake.push(unique);
        }

        Self {
            struct_names,
            struct_snake,
            struct_fields,
            enum_names,
            enum_snake,
            enum_variants,
            enum_variant_fields,
            union_names,
            union_snake,
            union_variants,
            fn_names,
            comp_snake,
        }
    }

    pub fn enum_variant_fields(&self, schema_id: u16, variant_idx: usize) -> Option<&[String]> {
        self.enum_variant_fields
            .get(&schema_id)
            .and_then(|variants| variants.get(variant_idx))
            .map(Vec::as_slice)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerHandleEncodeMode {
    SealedHandle,
    PushHandle,
}

#[derive(Debug, Clone, Copy)]
pub struct RustTypeOverrides<'a> {
    pub structs: &'a BTreeMap<u16, String>,
    pub enums: &'a BTreeMap<u16, String>,
    pub unions: &'a BTreeMap<u16, String>,
    pub prefix: &'a str,
}

pub fn format_rust_type(
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    type_prefix: Option<&str>,
    server_handle_type: &str,
) -> String {
    format_rust_type_with_overrides(ir, names, ty, type_prefix, None, server_handle_type)
}

pub fn format_rust_type_with_overrides(
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    type_prefix: Option<&str>,
    overrides: Option<RustTypeOverrides<'_>>,
    server_handle_type: &str,
) -> String {
    let fmt_id = |id, fallback: &str| {
        ir.resolve_type(id).map_or_else(
            || fallback.to_owned(),
            |t| {
                format_rust_type_with_overrides(
                    ir,
                    names,
                    t,
                    type_prefix,
                    overrides,
                    server_handle_type,
                )
            },
        )
    };
    let resolve_named =
        |sid: u16, ov: Option<&BTreeMap<u16, String>>, table: &BTreeMap<u16, String>| {
            if let (Some(o), Some(ov_map)) = (overrides, ov)
                && let Some(in_name) = ov_map.get(&sid)
            {
                return qualify_name((!o.prefix.is_empty()).then_some(o.prefix), in_name);
            }
            table
                .get(&sid)
                .map_or_else(|| "()".to_owned(), |name| qualify_name(type_prefix, name))
        };
    match ty {
        IrType::Unit => "()".to_owned(),
        IrType::Bool => "bool".to_owned(),
        IrType::I32 => "i32".to_owned(),
        IrType::I64 | IrType::Timestamp => "i64".to_owned(),
        IrType::F64 => "f64".to_owned(),
        IrType::Utf8Str => "String".to_owned(),
        IrType::TrustedHtml => "kelva::TrustedHtml".to_owned(),
        IrType::Bytes => "Vec<u8>".to_owned(),
        IrType::Option(id) => format!("Option<{}>", fmt_id(id, "()")),
        IrType::List(id) => format!("Vec<{}>", fmt_id(id, "()")),
        IrType::Map(k, v) => {
            format!(
                "std::collections::BTreeMap<{}, {}>",
                fmt_id(k, "String"),
                fmt_id(v, "()")
            )
        }
        IrType::Set(id) => format!("std::collections::BTreeSet<{}>", fmt_id(id, "String")),
        IrType::Tuple(sid) => {
            let Some(schema) = ir.resolve_tuple(sid) else {
                return "()".to_owned();
            };
            if schema.elements.is_empty() {
                return "()".to_owned();
            }
            let parts: Vec<String> = schema
                .elements
                .iter()
                .map(|&tid| fmt_id(tid, "()"))
                .collect();
            if parts.len() == 1 {
                format!("({},)", parts[0])
            } else {
                format!("({})", parts.join(", "))
            }
        }
        IrType::Union(sid) => resolve_named(sid, overrides.map(|o| o.unions), &names.union_names),
        IrType::Struct(sid) => {
            resolve_named(sid, overrides.map(|o| o.structs), &names.struct_names)
        }
        IrType::TaggedEnum(sid) => {
            resolve_named(sid, overrides.map(|o| o.enums), &names.enum_names)
        }
        IrType::ServerHandle { .. } => server_handle_type.to_owned(),
    }
}

pub fn format_rust_field_type(
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    boxed: bool,
    type_prefix: Option<&str>,
    server_handle_type: &str,
) -> String {
    format_rust_field_type_with_overrides(
        ir,
        names,
        ty,
        boxed,
        type_prefix,
        None,
        server_handle_type,
    )
}

pub fn format_rust_field_type_with_overrides(
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    boxed: bool,
    type_prefix: Option<&str>,
    overrides: Option<RustTypeOverrides<'_>>,
    server_handle_type: &str,
) -> String {
    let fmt = |t| {
        format_rust_type_with_overrides(ir, names, t, type_prefix, overrides, server_handle_type)
    };
    if boxed {
        if let IrType::Option(inner_id) = ty
            && let Some(inner_ty) = ir.resolve_type(inner_id)
        {
            return format!("Option<Box<{}>>", fmt(inner_ty));
        }
        return format!("Box<{}>", fmt(ty));
    }
    fmt(ty)
}

pub fn emit_struct_type_def<S: BuildHasher>(
    w: &mut CodeWriter,
    s: &IrStructSchema,
    name: &str,
    fnames: &[String],
    cyclic: &HashSet<(u16, usize), S>,
    fmt_field: impl Fn(IrType, bool) -> String,
) {
    if s.fields.is_empty() {
        w.line("#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]");
        w.line_fmt(format_args!("pub struct {name} {{}}"));
        w.blank();
        return;
    }
    w.line("#[derive(Debug, Clone, PartialEq)]");
    w.block(&format!("pub struct {name}"), |w| {
        for (idx, field) in s.fields.iter().enumerate() {
            let fty = fmt_field(field.ty, cyclic.contains(&(s.schema_id, idx)));
            w.line_fmt(format_args!("pub {}: {fty},", fnames[idx]));
        }
    });
    w.blank();
}

pub fn emit_enum_type_def<S: BuildHasher>(
    w: &mut CodeWriter,
    e: &IrEnumSchema,
    name: &str,
    names: &RustNameTable,
    cyclic: &HashSet<(u16, usize, usize), S>,
    fmt_field: impl Fn(IrType, bool) -> String,
) {
    let vnames = &names.enum_variants[&e.schema_id];
    w.line("#[derive(Debug, Clone, PartialEq)]");
    w.block(&format!("pub enum {name}"), |w| {
        for (v_idx, variant) in e.variants.iter().enumerate() {
            let vname = &vnames[v_idx];
            if variant.fields.is_empty() {
                w.line_fmt(format_args!("{vname},"));
            } else {
                let vfnames = names.enum_variant_fields(e.schema_id, v_idx).unwrap_or(&[]);
                w.block_suffix(vname, ",", |w| {
                    for (f_idx, field) in variant.fields.iter().enumerate() {
                        let fty =
                            fmt_field(field.ty, cyclic.contains(&(e.schema_id, v_idx, f_idx)));
                        w.line_fmt(format_args!("{}: {fty},", vfnames[f_idx]));
                    }
                });
            }
        }
    });
    w.blank();
}

pub fn emit_union_type_def<S: BuildHasher>(
    w: &mut CodeWriter,
    ir: &SsrIrModule,
    u: &IrUnionSchema,
    name: &str,
    vnames: &[String],
    cyclic: &HashSet<(u16, usize), S>,
    fmt_field: impl Fn(IrType, bool) -> String,
) {
    w.line("#[derive(Debug, Clone, PartialEq)]");
    w.block(&format!("pub enum {name}"), |w| {
        for (v_idx, &tid) in u.variants.iter().enumerate() {
            let boxed = cyclic.contains(&(u.schema_id, v_idx));
            let vty = ir
                .resolve_type(tid)
                .map_or_else(|| "()".to_owned(), |t| fmt_field(t, boxed));
            w.line_fmt(format_args!("{}({vty}),", vnames[v_idx]));
        }
    });
    w.blank();
}

pub fn emit_encode_slot_expr(
    ir: &SsrIrModule,
    names: &RustNameTable,
    kbp_expr: &str,
    ty: IrType,
    val_ref: &str,
    fn_prefix: Option<&str>,
    handle_mode: ServerHandleEncodeMode,
) -> String {
    match ty {
        IrType::Unit => "kelva::kbp::TaggedSlot::null()".to_owned(),
        IrType::Bool => format!("kelva::kbp::TaggedSlot::bool(*({val_ref}))"),
        IrType::I32 => format!("kelva::kbp::TaggedSlot::i32(*({val_ref}))"),
        IrType::I64 => format!("{kbp_expr}.encode_i64(*({val_ref}))"),
        IrType::F64 => format!("{kbp_expr}.encode_f64(*({val_ref}))"),
        IrType::Timestamp => format!("{kbp_expr}.encode_timestamp(*({val_ref}))"),
        IrType::Utf8Str | IrType::TrustedHtml => {
            format!("{kbp_expr}.encode_str(({val_ref}).as_str())")
        }
        IrType::Bytes => format!("{kbp_expr}.encode_bytes(({val_ref}).as_slice())"),
        IrType::ServerHandle { .. } => match handle_mode {
            ServerHandleEncodeMode::SealedHandle => format!("({val_ref}).as_slot()"),
            ServerHandleEncodeMode::PushHandle => {
                format!("{kbp_expr}.push_handle(({val_ref}).mode(), ({val_ref}).bytes())")
            }
        },
        IrType::Struct(sid) => {
            if let Some(snake) = names.struct_snake.get(&sid) {
                let enc_fn = qualify_name(fn_prefix, &format!("encode_{snake}_kbp"));
                format!(
                    "{{ let __off = {enc_fn}({kbp_expr}, {val_ref}); kelva::kbp::TaggedSlot::struct_at({sid}, __off) }}"
                )
            } else {
                format!("kelva::kbp::TaggedSlot::struct_at({sid}, 0)")
            }
        }
        IrType::TaggedEnum(sid) => {
            if let Some(snake) = names.enum_snake.get(&sid) {
                let enc_fn = qualify_name(fn_prefix, &format!("encode_{snake}_kbp"));
                format!("{enc_fn}({kbp_expr}, {val_ref})")
            } else {
                "kelva::kbp::TaggedSlot::null()".to_owned()
            }
        }
        IrType::Option(inner_id) => {
            if let Some(inner_ty) = ir.resolve_type(inner_id) {
                let inner_enc = emit_encode_slot_expr(
                    ir,
                    names,
                    kbp_expr,
                    inner_ty,
                    "__inner",
                    fn_prefix,
                    handle_mode,
                );
                format!(
                    "match ({val_ref}).as_ref() {{ Some(__inner) => {inner_enc}, None => kelva::kbp::TaggedSlot::null() }}"
                )
            } else {
                "kelva::kbp::TaggedSlot::null()".to_owned()
            }
        }
        IrType::List(elem_id) | IrType::Set(elem_id) => {
            let method = if matches!(ty, IrType::List(_)) {
                "encode_array"
            } else {
                "encode_set"
            };
            if let Some(elem_ty) = ir.resolve_type(elem_id) {
                let elem_enc = emit_encode_slot_expr(
                    ir,
                    names,
                    kbp_expr,
                    elem_ty,
                    "__elem",
                    fn_prefix,
                    handle_mode,
                );
                format!(
                    "{{ let mut __items = Vec::with_capacity(({val_ref}).len()); for __elem in {val_ref} {{ __items.push({elem_enc}); }} {kbp_expr}.{method}(&__items) }}"
                )
            } else {
                format!("{kbp_expr}.{method}(&[])")
            }
        }
        IrType::Map(k_id, v_id) => {
            if let (Some(k_ty), Some(v_ty)) = (ir.resolve_type(k_id), ir.resolve_type(v_id)) {
                let k_enc =
                    emit_encode_slot_expr(ir, names, kbp_expr, k_ty, "__k", fn_prefix, handle_mode);
                let v_enc =
                    emit_encode_slot_expr(ir, names, kbp_expr, v_ty, "__v", fn_prefix, handle_mode);
                format!(
                    "{{ let mut __entries = Vec::with_capacity(({val_ref}).len()); for (__k, __v) in ({val_ref}) {{ let __ks = {k_enc}; let __vs = {v_enc}; __entries.push((__ks, __vs)); }} {kbp_expr}.encode_map(&__entries) }}"
                )
            } else {
                format!("{kbp_expr}.encode_map(&[])")
            }
        }
        IrType::Tuple(sid) => {
            if let Some(schema) = ir.resolve_tuple(sid)
                && !schema.elements.is_empty()
            {
                let mut item_exprs = Vec::with_capacity(schema.elements.len());
                for (idx, &elem_id) in schema.elements.iter().enumerate() {
                    let elem_ref = format!("&__tuple.{idx}");
                    let enc = ir.resolve_type(elem_id).map_or_else(
                        || "kelva::kbp::TaggedSlot::null()".to_owned(),
                        |elem_ty| {
                            emit_encode_slot_expr(
                                ir,
                                names,
                                kbp_expr,
                                elem_ty,
                                &elem_ref,
                                fn_prefix,
                                handle_mode,
                            )
                        },
                    );
                    item_exprs.push(enc);
                }
                format!(
                    "{{ let __tuple = {val_ref}; let __items = [{}]; {kbp_expr}.encode_tuple(&__items) }}",
                    item_exprs.join(", ")
                )
            } else {
                format!("{kbp_expr}.encode_tuple(&[])")
            }
        }
        IrType::Union(sid) => {
            if let Some(snake) = names.union_snake.get(&sid) {
                let enc_fn = qualify_name(fn_prefix, &format!("encode_{snake}_kbp"));
                format!("{enc_fn}({kbp_expr}, {val_ref})")
            } else {
                "kelva::kbp::TaggedSlot::null()".to_owned()
            }
        }
    }
}

fn collect_field_names(fields: &[IrStructField]) -> Vec<String> {
    let mut used = HashSet::new();
    fields
        .iter()
        .enumerate()
        .map(|(idx, field)| {
            let raw = to_snake_raw(&field.name, "field");
            escape_rust_ident(&claim_unique(&mut used, raw, idx))
        })
        .collect()
}

fn qualify_name(prefix: Option<&str>, name: &str) -> String {
    match prefix {
        Some(p) if !p.is_empty() => format!("{p}::{name}"),
        _ => name.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn emit_dev_json_val(
    w: &mut CodeWriter,
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    val_ref: &str,
    handles_var: &str,
    out_var: &str,
    boxed: bool,
    depth: usize,
) {
    DevJsonEmitter {
        ir,
        names,
        handles_var,
        out_var,
    }
    .emit(w, ty, val_ref, boxed, depth);
}

struct DevJsonEmitter<'a> {
    ir: &'a SsrIrModule,
    names: &'a RustNameTable,
    handles_var: &'a str,
    out_var: &'a str,
}

impl DevJsonEmitter<'_> {
    fn write_null(&self, w: &mut CodeWriter) {
        w.line_fmt(format_args!(
            "kelva::ssr::dev_json::write_dev_val_null({});",
            self.out_var
        ));
    }

    fn emit(&self, w: &mut CodeWriter, ty: IrType, val_ref: &str, boxed: bool, depth: usize) {
        let out = self.out_var;
        if boxed {
            if let IrType::Option(inner_id) = ty {
                self.emit_opt(w, inner_id, val_ref, "as_deref", depth);
            } else {
                self.emit(w, ty, &format!("&**({val_ref})"), false, depth);
            }
            return;
        }
        if can_delegate_dev_json_to_trait(self.ir, self.names, ty) {
            w.line_fmt(format_args!(
                "kelva::ssr::ToDevIrJson::write_dev_ir_json_with_handles({val_ref}, {}, {out});",
                self.handles_var
            ));
            return;
        }
        match ty {
            IrType::Timestamp => w.line_fmt(format_args!(
                "kelva::ssr::dev_json::write_dev_val_timestamp({out}, *({val_ref}));"
            )),
            IrType::Bytes => w.line_fmt(format_args!(
                "kelva::ssr::dev_json::write_dev_val_bytes({out}, ({val_ref}).as_slice());"
            )),
            IrType::Tuple(sid) => {
                let tup_var = format!("__tup_{depth}");
                w.line_fmt(format_args!("let {tup_var} = {val_ref};"));
                w.line_fmt(format_args!("{out}.push_str(\"{{\\\"Tuple\\\":[\");"));
                if let Some(schema) = self.ir.resolve_tuple(sid) {
                    for (idx, &elem_id) in schema.elements.iter().enumerate() {
                        if idx > 0 {
                            w.line_fmt(format_args!("{out}.push(',');"));
                        }
                        if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                            self.emit(w, elem_ty, &format!("&{tup_var}.{idx}"), false, depth + 1);
                        } else {
                            self.write_null(w);
                        }
                    }
                }
                w.line_fmt(format_args!("{out}.push_str(\"]}}\");"));
            }
            IrType::Option(inner_id) => self.emit_opt(w, inner_id, val_ref, "as_ref", depth),
            IrType::List(elem_id) | IrType::Set(elem_id) => {
                let tag = if matches!(ty, IrType::List(_)) {
                    "List"
                } else {
                    "Set"
                };
                w.line_fmt(format_args!("{out}.push_str(\"{{\\\"{tag}\\\":[\");"));
                if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                    let (idx_var, val_var) = (format!("__i_{depth}"), format!("__v_{depth}"));
                    w.block(
                        &format!("for ({idx_var}, {val_var}) in ({val_ref}).iter().enumerate()"),
                        |w| {
                            w.line_fmt(format_args!("if {idx_var} > 0 {{ {out}.push(','); }}"));
                            self.emit(w, elem_ty, &val_var, false, depth + 1);
                        },
                    );
                }
                w.line_fmt(format_args!("{out}.push_str(\"]}}\");"));
            }
            IrType::Map(k_id, v_id) => {
                w.line_fmt(format_args!("{out}.push_str(\"{{\\\"Map\\\":[\");"));
                if let (Some(k_ty), Some(v_ty)) =
                    (self.ir.resolve_type(k_id), self.ir.resolve_type(v_id))
                {
                    let (i, k, v) = (
                        format!("__i_{depth}"),
                        format!("__k_{depth}"),
                        format!("__v_{depth}"),
                    );
                    w.block(
                        &format!("for ({i}, ({k}, {v})) in ({val_ref}).iter().enumerate()"),
                        |w| {
                            w.line_fmt(format_args!("if {i} > 0 {{ {out}.push(','); }}"));
                            w.line_fmt(format_args!("{out}.push('[');"));
                            self.emit(w, k_ty, &k, false, depth + 1);
                            w.line_fmt(format_args!("{out}.push(',');"));
                            self.emit(w, v_ty, &v, false, depth + 1);
                            w.line_fmt(format_args!("{out}.push(']');"));
                        },
                    );
                }
                w.line_fmt(format_args!("{out}.push_str(\"]}}\");"));
            }
            _ => self.write_null(w),
        }
    }

    fn emit_opt(
        &self,
        w: &mut CodeWriter,
        inner_id: kelvac_ir::TypeId,
        val_ref: &str,
        method: &str,
        depth: usize,
    ) {
        if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
            let var = format!("__opt_{depth}");
            w.block(&format!("match ({val_ref}).{method}()"), |w| {
                w.block(&format!("Some({var}) =>"), |w| {
                    self.emit(w, inner_ty, &var, false, depth + 1);
                });
                w.line_fmt(format_args!(
                    "None => kelva::ssr::dev_json::write_dev_val_null({}),",
                    self.out_var
                ));
            });
        } else {
            self.write_null(w);
        }
    }
}

fn can_delegate_dev_json_to_trait(ir: &SsrIrModule, names: &RustNameTable, ty: IrType) -> bool {
    match ty {
        IrType::Unit
        | IrType::Bool
        | IrType::I32
        | IrType::I64
        | IrType::F64
        | IrType::Utf8Str
        | IrType::TrustedHtml
        | IrType::ServerHandle { .. } => true,
        IrType::Struct(sid) => names.struct_names.contains_key(&sid),
        IrType::TaggedEnum(sid) => names.enum_names.contains_key(&sid),
        IrType::Union(sid) => names.union_names.contains_key(&sid),
        IrType::Option(id) | IrType::List(id) | IrType::Set(id) => ir
            .resolve_type(id)
            .is_some_and(|inner| can_delegate_dev_json_to_trait(ir, names, inner)),
        IrType::Map(k, v) => {
            ir.resolve_type(k)
                .is_some_and(|kt| can_delegate_dev_json_to_trait(ir, names, kt))
                && ir
                    .resolve_type(v)
                    .is_some_and(|vt| can_delegate_dev_json_to_trait(ir, names, vt))
        }
        IrType::Timestamp | IrType::Bytes | IrType::Tuple(_) => false,
    }
}

pub fn collect_referenced_schemas<S1: BuildHasher, S2: BuildHasher>(
    ir: &SsrIrModule,
    structs_by_id: &HashMap<u16, &IrStructSchema, S1>,
    enums_by_id: &HashMap<u16, &IrEnumSchema, S1>,
    ty: IrType,
    structs: &mut HashSet<u16, S2>,
    enums: &mut HashSet<u16, S2>,
    unions: &mut HashSet<u16, S2>,
) {
    struct Collector<'a, S1, S2> {
        ir: &'a SsrIrModule,
        structs_by_id: &'a HashMap<u16, &'a IrStructSchema, S1>,
        enums_by_id: &'a HashMap<u16, &'a IrEnumSchema, S1>,
        structs: &'a mut HashSet<u16, S2>,
        enums: &'a mut HashSet<u16, S2>,
        unions: &'a mut HashSet<u16, S2>,
    }
    impl<S1: BuildHasher, S2: BuildHasher> Collector<'_, S1, S2> {
        fn visit(&mut self, ty: IrType) {
            match ty {
                IrType::Option(id) | IrType::List(id) | IrType::Set(id) => {
                    if let Some(t) = self.ir.resolve_type(id) {
                        self.visit(t);
                    }
                }
                IrType::Map(k, v) => {
                    for id in [k, v] {
                        if let Some(t) = self.ir.resolve_type(id) {
                            self.visit(t);
                        }
                    }
                }
                IrType::Tuple(sid) => {
                    if let Some(s) = self.ir.resolve_tuple(sid) {
                        for &tid in &s.elements {
                            if let Some(t) = self.ir.resolve_type(tid) {
                                self.visit(t);
                            }
                        }
                    }
                }
                IrType::Struct(sid) => {
                    if self.structs.insert(sid)
                        && let Some(s) = self.structs_by_id.get(&sid)
                    {
                        for f in &s.fields {
                            self.visit(f.ty);
                        }
                    }
                }
                IrType::TaggedEnum(sid) => {
                    if self.enums.insert(sid)
                        && let Some(e) = self.enums_by_id.get(&sid)
                    {
                        for v in &e.variants {
                            for f in &v.fields {
                                self.visit(f.ty);
                            }
                        }
                    }
                }
                IrType::Union(sid) => {
                    if self.unions.insert(sid)
                        && let Some(u) = self.ir.resolve_union(sid)
                    {
                        for &tid in &u.variants {
                            if let Some(t) = self.ir.resolve_type(tid) {
                                self.visit(t);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Collector {
        ir,
        structs_by_id,
        enums_by_id,
        structs,
        enums,
        unions,
    }
    .visit(ty);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum InlineNode {
    Struct(u16),
    Enum(u16),
    Union(u16),
}

pub fn detect_cyclic_fields(ir: &SsrIrModule) -> CyclicFields {
    let mut adj: HashMap<InlineNode, Vec<InlineNode>> = HashMap::new();

    for s in &ir.structs {
        let mut edges = Vec::new();
        for field in &s.fields {
            collect_inline_targets(ir, field.ty, &mut edges, &mut HashSet::new());
        }
        adj.insert(InlineNode::Struct(s.schema_id), edges);
    }

    for e in &ir.enums {
        let mut edges = Vec::new();
        for variant in &e.variants {
            for field in &variant.fields {
                collect_inline_targets(ir, field.ty, &mut edges, &mut HashSet::new());
            }
        }
        adj.insert(InlineNode::Enum(e.schema_id), edges);
    }

    for u in &ir.unions {
        let mut edges = Vec::new();
        for &tid in &u.variants {
            if let Some(ty) = ir.resolve_type(tid) {
                collect_inline_targets(ir, ty, &mut edges, &mut HashSet::new());
            }
        }
        adj.insert(InlineNode::Union(u.schema_id), edges);
    }

    let is_cyclic = |ty: IrType, goal: InlineNode| {
        let mut targets = Vec::new();
        collect_inline_targets(ir, ty, &mut targets, &mut HashSet::new());
        targets
            .into_iter()
            .any(|t| can_reach_node(&adj, t, goal, &mut HashSet::new()))
    };

    let mut struct_fields = Vec::new();
    for s in &ir.structs {
        let goal = InlineNode::Struct(s.schema_id);
        for (idx, field) in s.fields.iter().enumerate() {
            if is_cyclic(field.ty, goal) {
                struct_fields.push((s.schema_id, idx));
            }
        }
    }

    let mut enum_variant_fields = Vec::new();
    for e in &ir.enums {
        let goal = InlineNode::Enum(e.schema_id);
        for (v_idx, variant) in e.variants.iter().enumerate() {
            for (f_idx, field) in variant.fields.iter().enumerate() {
                if is_cyclic(field.ty, goal) {
                    enum_variant_fields.push((e.schema_id, v_idx, f_idx));
                }
            }
        }
    }

    let mut union_variants = Vec::new();
    for u in &ir.unions {
        let goal = InlineNode::Union(u.schema_id);
        for (v_idx, &tid) in u.variants.iter().enumerate() {
            if let Some(ty) = ir.resolve_type(tid)
                && is_cyclic(ty, goal)
            {
                union_variants.push((u.schema_id, v_idx));
            }
        }
    }

    CyclicFields {
        struct_fields,
        enum_variant_fields,
        union_variants,
    }
}

fn collect_inline_targets(
    ir: &SsrIrModule,
    ty: IrType,
    out: &mut Vec<InlineNode>,
    seen_types: &mut HashSet<IrType>,
) {
    if !seen_types.insert(ty) {
        return;
    }
    match ty {
        IrType::Struct(sid) => out.push(InlineNode::Struct(sid)),
        IrType::TaggedEnum(eid) => out.push(InlineNode::Enum(eid)),
        IrType::Union(uid) => out.push(InlineNode::Union(uid)),
        IrType::Option(inner_id) => {
            if let Some(inner_ty) = ir.resolve_type(inner_id) {
                collect_inline_targets(ir, inner_ty, out, seen_types);
            }
        }
        IrType::Tuple(tid) => {
            if let Some(schema) = ir.resolve_tuple(tid) {
                for &elem_id in &schema.elements {
                    if let Some(elem_ty) = ir.resolve_type(elem_id) {
                        collect_inline_targets(ir, elem_ty, out, seen_types);
                    }
                }
            }
        }
        IrType::Unit
        | IrType::Bool
        | IrType::I32
        | IrType::I64
        | IrType::F64
        | IrType::Utf8Str
        | IrType::TrustedHtml
        | IrType::Bytes
        | IrType::Timestamp
        | IrType::List(_)
        | IrType::Map(_, _)
        | IrType::Set(_)
        | IrType::ServerHandle { .. } => {}
    }
}

fn can_reach_node(
    adj: &HashMap<InlineNode, Vec<InlineNode>>,
    current: InlineNode,
    goal: InlineNode,
    visited: &mut HashSet<InlineNode>,
) -> bool {
    if current == goal {
        return true;
    }
    if !visited.insert(current) {
        return false;
    }
    if let Some(neighbors) = adj.get(&current) {
        for &next in neighbors {
            if can_reach_node(adj, next, goal, visited) {
                return true;
            }
        }
    }
    false
}

pub fn to_snake_raw(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let mut prev_lower_or_digit = false;
    let mut prev_underscore = true;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() {
                if prev_lower_or_digit && !prev_underscore {
                    out.push('_');
                }
                out.push(ch.to_ascii_lowercase());
                prev_lower_or_digit = false;
                prev_underscore = false;
            } else {
                out.push(ch);
                prev_lower_or_digit = true;
                prev_underscore = false;
            }
        } else if !prev_underscore {
            out.push('_');
            prev_lower_or_digit = false;
            prev_underscore = true;
        }
    }

    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return fallback.to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    out
}

pub fn to_pascal_ident(input: &str, fallback: &str) -> String {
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
        return fallback.to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'T');
    }
    if matches!(out.as_str(), "Self") {
        out.push_str("Type");
    }
    out
}

pub fn escape_rust_ident(ident: &str) -> String {
    match ident {
        "self" | "Self" | "super" | "crate" => format!("{ident}_"),
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "gen" | "macro" | "override" | "priv" | "try" | "typeof"
        | "unsized" | "virtual" | "yield" => format!("r#{ident}"),
        _ => ident.to_owned(),
    }
}

pub fn claim_unique<S: BuildHasher>(
    used: &mut HashSet<String, S>,
    base: String,
    id: impl fmt::Display,
) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let candidate = format!("{base}_{id}");
    if used.insert(candidate.clone()) {
        return candidate;
    }
    let mut n = 2u32;
    loop {
        let next = format!("{base}_{id}_{n}");
        if used.insert(next.clone()) {
            return next;
        }
        n += 1;
    }
}
