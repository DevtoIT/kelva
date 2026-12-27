use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use kelvac_ir::{IrType, LocalId};
use oxc_ast::AstKind;
use oxc_ast::ast::Expression;
use oxc_semantic::{Semantic, SymbolId};
use oxc_span::{GetSpan, Span};

use crate::schema::SchemaRegistry;

#[derive(Debug, Clone)]
pub(crate) struct TrackedSignal {
    pub(crate) local_sig_idx: u16,
    pub(crate) symbol_id: SymbolId,
    pub(crate) name: String,
    pub(crate) field_name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct TrackedLocal {
    pub(crate) symbol_id: SymbolId,
    pub(crate) name: String,
    pub(crate) is_mutable: bool,
    pub(crate) is_ref: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct NestedScopeVar {
    pub(crate) symbol_id: SymbolId,
    pub(crate) name: String,
    pub(crate) local_id: LocalId,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CaptureSummary {
    pub(crate) captured_signals: Vec<u16>,
    pub(crate) captured_locals: Vec<String>,
    pub(crate) uses_mount_scope: bool,
    pub(crate) nested_captures: Vec<NestedScopeVar>,
}

pub(crate) fn span_contains(outer: Span, inner: Span) -> bool {
    inner.start >= outer.start && inner.end <= outer.end
}

pub(crate) fn symbol_referenced_in_span(
    semantic: &Semantic<'_>,
    symbol_id: SymbolId,
    target_span: Span,
) -> bool {
    semantic
        .symbol_references(symbol_id)
        .any(|reference| span_contains(target_span, semantic.reference_span(reference)))
}

pub(crate) fn signal_referenced_in_span(
    semantic: &Semantic<'_>,
    signal: &TrackedSignal,
    target_span: Span,
) -> bool {
    let Some(field) = &signal.field_name else {
        return symbol_referenced_in_span(semantic, signal.symbol_id, target_span);
    };

    for reference in semantic.symbol_references(signal.symbol_id) {
        let ref_span = semantic.reference_span(reference);
        if !span_contains(target_span, ref_span) {
            continue;
        }
        let mut cursor = reference.node_id();
        loop {
            let parent = semantic.nodes().parent_node(cursor);
            match parent.kind() {
                AstKind::ParenthesizedExpression(_)
                | AstKind::TSAsExpression(_)
                | AstKind::TSNonNullExpression(_)
                | AstKind::TSSatisfiesExpression(_) => {
                    let next = parent.id();
                    if next == cursor {
                        return true;
                    }
                    cursor = next;
                }
                AstKind::StaticMemberExpression(member)
                    if span_contains(member.object.span(), ref_span) =>
                {
                    if member.property.name.as_str() == field.as_str() {
                        return true;
                    }
                    break;
                }
                AstKind::ComputedMemberExpression(member)
                    if span_contains(member.object.span(), ref_span) =>
                {
                    if let Expression::StringLiteral(lit) = &member.expression {
                        if lit.value.as_str() == Some(field.as_str()) {
                            return true;
                        }
                        break;
                    }
                    return true;
                }
                _ => return true,
            }
        }
    }

    false
}

pub(crate) fn compute_shared_mount_locals(
    semantic: &Semantic<'_>,
    locals: &[TrackedLocal],
    mount_spans: &[Span],
    handler_spans: &[Span],
) -> HashSet<SymbolId> {
    let mut shared = HashSet::new();
    for local in locals {
        let used_in_mount = mount_spans
            .iter()
            .any(|&span| symbol_referenced_in_span(semantic, local.symbol_id, span));
        if !used_in_mount {
            continue;
        }
        if local.is_ref {
            shared.insert(local.symbol_id);
            continue;
        }
        let used_in_handler = handler_spans
            .iter()
            .any(|&span| symbol_referenced_in_span(semantic, local.symbol_id, span));
        if local.is_mutable && used_in_handler {
            shared.insert(local.symbol_id);
        }
    }
    shared
}

pub(crate) fn classify_closure_captures(
    semantic: &Semantic<'_>,
    closure_span: Span,
    signals: &[TrackedSignal],
    locals: &[TrackedLocal],
    shared_mount_locals: &HashSet<SymbolId>,
    nested_vars: &[NestedScopeVar],
    is_mount_hook: bool,
) -> CaptureSummary {
    let mut captured_signals = BTreeSet::new();
    for sig in signals {
        if signal_referenced_in_span(semantic, sig, closure_span) {
            captured_signals.insert(sig.local_sig_idx);
        }
    }

    let mut captured_locals = BTreeSet::new();
    let mut uses_mount_scope = false;

    for local in locals {
        if symbol_referenced_in_span(semantic, local.symbol_id, closure_span) {
            if shared_mount_locals.contains(&local.symbol_id) {
                captured_locals.insert(local.name.clone());
                uses_mount_scope = true;
            } else if local.is_ref || !local.is_mutable || is_mount_hook {
                captured_locals.insert(local.name.clone());
                if is_mount_hook {
                    uses_mount_scope = true;
                }
            }
        }
    }

    let mut nested_captures = Vec::new();
    for var in nested_vars {
        if symbol_referenced_in_span(semantic, var.symbol_id, closure_span) {
            captured_locals.insert(var.name.clone());
            nested_captures.push(var.clone());
        }
    }

    CaptureSummary {
        captured_signals: captured_signals.into_iter().collect(),
        captured_locals: captured_locals.into_iter().collect(),
        uses_mount_scope,
        nested_captures,
    }
}

pub(crate) fn topo_sort_computed(nodes: &[(u16, Vec<u16>)]) -> Result<Vec<u16>, Vec<u16>> {
    let computed_set: HashSet<u16> = nodes.iter().map(|(id, _)| *id).collect();
    let mut in_degree: HashMap<u16, usize> = HashMap::new();
    let mut dependents: HashMap<u16, Vec<u16>> = HashMap::new();

    for &(id, _) in nodes {
        in_degree.insert(id, 0);
    }

    for (id, deps) in nodes {
        let mut seen = HashSet::new();
        for &dep in deps {
            if computed_set.contains(&dep) && seen.insert(dep) {
                *in_degree.entry(*id).or_insert(0) += 1;
                dependents.entry(dep).or_default().push(*id);
            }
        }
    }

    let mut queue: VecDeque<u16> = VecDeque::new();
    for &(id, _) in nodes {
        if in_degree.get(&id).copied().unwrap_or(0) == 0 {
            queue.push_back(id);
        }
    }

    let mut order = Vec::with_capacity(nodes.len());
    while let Some(id) = queue.pop_front() {
        order.push(id);
        if let Some(children) = dependents.get(&id) {
            for &child in children {
                if let Some(deg) = in_degree.get_mut(&child) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(child);
                    }
                }
            }
        }
    }

    if order.len() != nodes.len() {
        let cyclic: Vec<u16> = nodes
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !order.contains(id))
            .collect();
        return Err(cyclic);
    }

    Ok(order)
}

pub(crate) fn detect_kbp_runtime_usage(source: &str, span: Span, captured_signals: &[u16]) -> bool {
    const NEEDLES: &[&str] = &[
        "readSignal",
        "writeSignal",
        "readScope",
        "pushFrame",
        "decodeB85",
        "__KELVA__",
    ];
    if !captured_signals.is_empty() {
        return true;
    }
    let slice = source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("");
    NEEDLES.iter().any(|needle| slice.contains(needle))
}

pub(crate) fn classify_kbp_type_needs(ty: IrType, schemas: &SchemaRegistry<'_>) -> (bool, bool) {
    let mut visited_tuples = HashSet::new();
    let mut visited_unions = HashSet::new();
    classify_kbp_type_needs_inner(ty, schemas, &mut visited_tuples, &mut visited_unions)
}

fn classify_kbp_type_needs_inner(
    ty: IrType,
    schemas: &SchemaRegistry<'_>,
    visited_tuples: &mut HashSet<u16>,
    visited_unions: &mut HashSet<u16>,
) -> (bool, bool) {
    match ty {
        IrType::Unit
        | IrType::Bool
        | IrType::I32
        | IrType::F64
        | IrType::Utf8Str
        | IrType::TrustedHtml => (false, false),
        IrType::Option(inner_id) => schemas
            .resolve_type_id(inner_id)
            .map_or((false, false), |inner| {
                classify_kbp_type_needs_inner(inner, schemas, visited_tuples, visited_unions)
            }),
        IrType::Struct(_) | IrType::TaggedEnum(_) => (true, true),
        IrType::List(inner_id) | IrType::Set(inner_id) => {
            let (_, schemas_needed) =
                schemas
                    .resolve_type_id(inner_id)
                    .map_or((false, false), |inner| {
                        classify_kbp_type_needs_inner(
                            inner,
                            schemas,
                            visited_tuples,
                            visited_unions,
                        )
                    });
            (true, schemas_needed)
        }
        IrType::Map(k_id, v_id) => {
            let (_, ks) = schemas
                .resolve_type_id(k_id)
                .map_or((false, false), |inner| {
                    classify_kbp_type_needs_inner(inner, schemas, visited_tuples, visited_unions)
                });
            let (_, vs) = schemas
                .resolve_type_id(v_id)
                .map_or((false, false), |inner| {
                    classify_kbp_type_needs_inner(inner, schemas, visited_tuples, visited_unions)
                });
            (true, ks || vs)
        }
        IrType::Tuple(id) => {
            if !visited_tuples.insert(id) {
                return (true, false);
            }
            let mut schemas_needed = false;
            if let Some(tuple) = schemas.get_tuple(id) {
                for &elem_id in &tuple.elements {
                    if let Some(elem_ty) = schemas.resolve_type_id(elem_id) {
                        let (_, s) = classify_kbp_type_needs_inner(
                            elem_ty,
                            schemas,
                            visited_tuples,
                            visited_unions,
                        );
                        if s {
                            schemas_needed = true;
                            break;
                        }
                    }
                }
            }
            (true, schemas_needed)
        }
        IrType::Union(id) => {
            if !visited_unions.insert(id) {
                return (true, false);
            }
            let mut schemas_needed = false;
            if let Some(union) = schemas.get_union(id) {
                for &var_id in &union.variants {
                    if let Some(var_ty) = schemas.resolve_type_id(var_id) {
                        let (_, s) = classify_kbp_type_needs_inner(
                            var_ty,
                            schemas,
                            visited_tuples,
                            visited_unions,
                        );
                        if s {
                            schemas_needed = true;
                            break;
                        }
                    }
                }
            }
            (true, schemas_needed)
        }
        IrType::I64 | IrType::Bytes | IrType::Timestamp | IrType::ServerHandle { .. } => {
            (true, false)
        }
    }
}

pub(crate) fn compute_signals_kbp_needs(
    captured_signals: &[u16],
    signal_types: &HashMap<u16, IrType>,
    computed_deps: &HashMap<u16, Vec<u16>>,
    schemas: &SchemaRegistry<'_>,
) -> (bool, bool) {
    let mut complex = false;
    let mut needs_schemas = false;
    let mut visited: HashSet<u16> = HashSet::with_capacity(captured_signals.len());
    let mut queue: VecDeque<u16> = VecDeque::with_capacity(captured_signals.len());

    for &sig_idx in captured_signals {
        if visited.insert(sig_idx) {
            queue.push_back(sig_idx);
        }
    }

    while let Some(sig_idx) = queue.pop_front() {
        if let Some(&ty) = signal_types.get(&sig_idx) {
            let (c, s) = classify_kbp_type_needs(ty, schemas);
            complex |= c;
            needs_schemas |= s;
        }
        if let Some(deps) = computed_deps.get(&sig_idx) {
            for &dep in deps {
                if visited.insert(dep) {
                    queue.push_back(dep);
                }
            }
        }
    }

    (complex, needs_schemas)
}
