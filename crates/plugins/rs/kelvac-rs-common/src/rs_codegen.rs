use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::BuildHasher;

use kelvac_ir::{IrType, PureFnId, SsrIrModule};
use serde::{Deserialize, Serialize};

use crate::abi::CyclicFields;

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

            let mut used_fields = HashSet::new();
            let mut fnames = Vec::with_capacity(s.fields.len());
            for (idx, field) in s.fields.iter().enumerate() {
                let raw = to_snake_raw(&field.name, "field");
                let unique = claim_unique(&mut used_fields, raw, idx);
                fnames.push(escape_rust_ident(&unique));
            }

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
                let vname = claim_unique(&mut used_variants, vbase, v_idx);
                vnames.push(vname);

                let mut used_vf = HashSet::new();
                let mut vfnames = Vec::with_capacity(variant.fields.len());
                for (f_idx, field) in variant.fields.iter().enumerate() {
                    let raw = to_snake_raw(&field.name, "field");
                    let unique = claim_unique(&mut used_vf, raw, f_idx);
                    vfnames.push(escape_rust_ident(&unique));
                }
                all_vfnames.push(vfnames);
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

pub fn format_rust_type(
    ir: &SsrIrModule,
    names: &RustNameTable,
    ty: IrType,
    type_prefix: Option<&str>,
    server_handle_type: &str,
) -> String {
    match ty {
        IrType::Bool => "bool".to_owned(),
        IrType::I32 => "i32".to_owned(),
        IrType::I64 | IrType::Timestamp => "i64".to_owned(),
        IrType::F64 => "f64".to_owned(),
        IrType::Utf8Str => "String".to_owned(),
        IrType::TrustedHtml => "kelva::TrustedHtml".to_owned(),
        IrType::Bytes => "Vec<u8>".to_owned(),
        IrType::Option(id) => {
            let inner = ir.resolve_type(id).map_or_else(
                || "()".to_owned(),
                |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
            );
            format!("Option<{inner}>")
        }
        IrType::List(id) => {
            let inner = ir.resolve_type(id).map_or_else(
                || "()".to_owned(),
                |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
            );
            format!("Vec<{inner}>")
        }
        IrType::Map(k, v) => {
            let kt = ir.resolve_type(k).map_or_else(
                || "String".to_owned(),
                |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
            );
            let vt = ir.resolve_type(v).map_or_else(
                || "()".to_owned(),
                |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
            );
            format!("std::collections::BTreeMap<{kt}, {vt}>")
        }
        IrType::Set(id) => {
            let inner = ir.resolve_type(id).map_or_else(
                || "String".to_owned(),
                |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
            );
            format!("std::collections::BTreeSet<{inner}>")
        }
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
                .map(|&tid| {
                    ir.resolve_type(tid).map_or_else(
                        || "()".to_owned(),
                        |t| format_rust_type(ir, names, t, type_prefix, server_handle_type),
                    )
                })
                .collect();
            if parts.len() == 1 {
                format!("({},)", parts[0])
            } else {
                format!("({})", parts.join(", "))
            }
        }
        IrType::Union(sid) => names
            .union_names
            .get(&sid)
            .map_or_else(|| "()".to_owned(), |name| qualify_name(type_prefix, name)),
        IrType::Struct(sid) => names
            .struct_names
            .get(&sid)
            .map_or_else(|| "()".to_owned(), |name| qualify_name(type_prefix, name)),
        IrType::TaggedEnum(sid) => names
            .enum_names
            .get(&sid)
            .map_or_else(|| "()".to_owned(), |name| qualify_name(type_prefix, name)),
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
    if boxed {
        if let IrType::Option(inner_id) = ty
            && let Some(inner_ty) = ir.resolve_type(inner_id)
        {
            let inner = format_rust_type(ir, names, inner_ty, type_prefix, server_handle_type);
            return format!("Option<Box<{inner}>>");
        }
        let inner = format_rust_type(ir, names, ty, type_prefix, server_handle_type);
        return format!("Box<{inner}>");
    }
    format_rust_type(ir, names, ty, type_prefix, server_handle_type)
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
        IrType::List(elem_id) => {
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
                    "{{ let mut __items = Vec::with_capacity(({val_ref}).len()); for __elem in {val_ref} {{ __items.push({elem_enc}); }} {kbp_expr}.encode_array(&__items) }}"
                )
            } else {
                format!("{kbp_expr}.encode_array(&[])")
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
        IrType::Set(elem_id) => {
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
                    "{{ let mut __items = Vec::with_capacity(({val_ref}).len()); for __elem in {val_ref} {{ __items.push({elem_enc}); }} {kbp_expr}.encode_set(&__items) }}"
                )
            } else {
                format!("{kbp_expr}.encode_set(&[])")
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

fn qualify_name(prefix: Option<&str>, name: &str) -> String {
    match prefix {
        Some(p) => format!("{p}::{name}"),
        None => name.to_owned(),
    }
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

    let mut struct_fields = Vec::new();
    for s in &ir.structs {
        let goal = InlineNode::Struct(s.schema_id);
        for (idx, field) in s.fields.iter().enumerate() {
            let mut targets = Vec::new();
            collect_inline_targets(ir, field.ty, &mut targets, &mut HashSet::new());
            if targets
                .into_iter()
                .any(|t| can_reach_node(&adj, t, goal, &mut HashSet::new()))
            {
                struct_fields.push((s.schema_id, idx));
            }
        }
    }

    let mut enum_variant_fields = Vec::new();
    for e in &ir.enums {
        let goal = InlineNode::Enum(e.schema_id);
        for (v_idx, variant) in e.variants.iter().enumerate() {
            for (f_idx, field) in variant.fields.iter().enumerate() {
                let mut targets = Vec::new();
                collect_inline_targets(ir, field.ty, &mut targets, &mut HashSet::new());
                if targets
                    .into_iter()
                    .any(|t| can_reach_node(&adj, t, goal, &mut HashSet::new()))
                {
                    enum_variant_fields.push((e.schema_id, v_idx, f_idx));
                }
            }
        }
    }

    let mut union_variants = Vec::new();
    for u in &ir.unions {
        let goal = InlineNode::Union(u.schema_id);
        for (v_idx, &tid) in u.variants.iter().enumerate() {
            if let Some(ty) = ir.resolve_type(tid) {
                let mut targets = Vec::new();
                collect_inline_targets(ir, ty, &mut targets, &mut HashSet::new());
                if targets
                    .into_iter()
                    .any(|t| can_reach_node(&adj, t, goal, &mut HashSet::new()))
                {
                    union_variants.push((u.schema_id, v_idx));
                }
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
        IrType::Bool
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
