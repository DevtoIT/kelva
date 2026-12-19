use std::collections::{BTreeSet, HashMap, HashSet};

use oxc_ast::ast::{
    Argument, ArrowFunctionBody, AssignmentOperator, AssignmentTarget, BindingPattern, Expression,
    ForStatementLeft, FunctionBody, JSXAttributeItem, JSXAttributeValue, JSXChild, JSXElement,
    ObjectPropertyKind, SimpleAssignmentTarget, Statement, SwitchStatement, TSType, UpdateOperator,
    VariableDeclarationKind,
};
use oxc_semantic::SymbolId;
use oxc_span::{GetSpan, Span};

use kelvac_ir::{
    BinOpKind, BuiltinOp, ClientChunkEntry, ClientChunkKind, ClientRefBinding, IrComponent, IrExpr,
    IrFunction, IrPureStmt, IrType, LocalId, NodeSlotId, ScopeSlotId, SigSlotId, SsrInstr,
};

use crate::capture::{
    TrackedLocal, TrackedSignal, classify_closure_captures, classify_kbp_type_needs,
    compute_shared_mount_locals, detect_kbp_runtime_usage, signal_referenced_in_span,
    symbol_referenced_in_span, topo_sort_computed,
};
use crate::diag::FrontendDiagnostic;
use crate::graph::{ModuleSource, ParsedModule};
use crate::schema::{SchemaRegistry, property_key_name, type_name_ident};
use crate::verify::{verify_pure_body_statements, verify_pure_expr_constraints};

use super::expr::ExprLowerCtx;
use super::jsx::{JsxLowerCtx, JsxLowerInit, jsx_attr_name, parse_event_attr_name};
use super::{
    ChunkSpec, DiscoveredComponent, LazyHandlerInfo, LowerEmitState, LowerGraphCtx, LoweredExpr,
    SignalInfo, build_signal_chunk_meta, coerce_expr_to_type, collect_binding_symbols,
    is_expr_async, is_nullish_literal, unwrap_parens, unwrap_ts_wrappers,
};

pub(super) fn lower_pure_function(
    entry_idx: usize,
    ctx: &mut LowerGraphCtx<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<IrFunction> {
    let mut param_rest_sids: HashMap<Span, u16> = HashMap::new();
    {
        let entry = &ctx.pure_entries[entry_idx];
        let pats: Vec<(&BindingPattern<'_>, IrType)> = entry
            .param_patterns
            .iter()
            .map(|&(p, _, ty)| (p, ty))
            .collect();
        for (pat, ty) in pats {
            prealloc_rest_schemas(pat, ty, &mut ctx.schemas, &mut param_rest_sids);
        }
    }

    let entry = &ctx.pure_entries[entry_idx];
    let src = &ctx.graph.modules[entry.module_id.0];
    let expected_ret = (!entry.ret_ty_inferred).then_some(entry.ret_ty);

    if let Some(expr_body) = entry.fn_ast.arrow_expr_body() {
        if !verify_pure_expr_constraints(src, expr_body, diagnostics) {
            return None;
        }
        let mut expr_ctx = ExprLowerCtx::new_pure(ctx, entry);
        let mut body = Vec::new();
        for &(pat, local_id, ty) in &entry.param_patterns {
            bind_pattern(
                &mut expr_ctx,
                pat,
                IrExpr::Local(local_id),
                ty,
                &param_rest_sids,
                None,
                &mut |dst, lty, expr| {
                    body.push(IrPureStmt::Let { dst, ty: lty, expr });
                },
                diagnostics,
            );
        }
        let expr = expr_ctx.lower_expr_with_expected(expr_body, expected_ret, diagnostics)?;
        let ret_ty = if entry.ret_ty_inferred {
            expr.ty
        } else {
            entry.ret_ty
        };
        body.push(IrPureStmt::Return(expr.expr));
        return Some(IrFunction {
            id: entry.id,
            name: entry.name.clone(),
            params: entry.params.clone(),
            ret_ty,
            locals: expr_ctx.locals,
            body,
        });
    }

    let stmts = entry.fn_ast.body_stmts()?;
    if !verify_pure_body_statements(src, stmts, diagnostics) {
        return None;
    }

    let mut expr_ctx = ExprLowerCtx::new_pure(ctx, entry);
    let mut body = Vec::new();
    for &(pat, local_id, ty) in &entry.param_patterns {
        bind_pattern(
            &mut expr_ctx,
            pat,
            IrExpr::Local(local_id),
            ty,
            &param_rest_sids,
            None,
            &mut |dst, lty, expr| {
                body.push(IrPureStmt::Let { dst, ty: lty, expr });
            },
            diagnostics,
        );
    }
    let mut inferred_ret: Option<IrType> = None;
    body.extend(lower_pure_stmts(
        &mut expr_ctx,
        stmts,
        expected_ret,
        &mut inferred_ret,
        &param_rest_sids,
        diagnostics,
    ));

    let ret_ty = if entry.ret_ty_inferred {
        inferred_ret.unwrap_or(IrType::Utf8Str)
    } else {
        entry.ret_ty
    };

    Some(IrFunction {
        id: entry.id,
        name: entry.name.clone(),
        params: entry.params.clone(),
        ret_ty,
        locals: expr_ctx.locals,
        body,
    })
}

fn lower_pure_stmts<'a>(
    ctx: &mut ExprLowerCtx<'a, '_>,
    stmts: &'a [Statement<'a>],
    expected_ret: Option<IrType>,
    inferred_ret: &mut Option<IrType>,
    rest_sids: &HashMap<Span, u16>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Vec<IrPureStmt> {
    let mut out = Vec::new();
    for stmt in stmts {
        match stmt {
            Statement::VariableDeclaration(var_decl) => {
                for d in &var_decl.declarations {
                    let Some(init) = &d.init else {
                        continue;
                    };
                    if let Some(val) = ctx.lower_expr(init, diagnostics) {
                        bind_pattern(
                            ctx,
                            &d.id,
                            val.expr,
                            val.ty,
                            rest_sids,
                            None,
                            &mut |dst, ty, expr| {
                                out.push(IrPureStmt::Let { dst, ty, expr });
                            },
                            diagnostics,
                        );
                    }
                }
            }
            Statement::ExpressionStatement(es) => {
                if let Some((dst, expr)) = lower_assign_or_update(&es.expression, ctx, diagnostics)
                {
                    out.push(IrPureStmt::Assign { dst, expr });
                }
            }
            Statement::IfStatement(if_s) => {
                if let Some(cond) = ctx.lower_expr(&if_s.test, diagnostics) {
                    let cond_expr = expr_to_bool(cond.expr, cond.ty);
                    let then_body = lower_pure_stmts(
                        ctx,
                        stmt_as_slice(&if_s.consequent),
                        expected_ret,
                        inferred_ret,
                        rest_sids,
                        diagnostics,
                    );
                    let else_body = if_s.alternate.as_ref().map_or_else(Vec::new, |alt| {
                        lower_pure_stmts(
                            ctx,
                            stmt_as_slice(alt),
                            expected_ret,
                            inferred_ret,
                            rest_sids,
                            diagnostics,
                        )
                    });
                    out.push(IrPureStmt::If {
                        cond: cond_expr,
                        then_body,
                        else_body,
                    });
                }
            }
            Statement::WhileStatement(w) => {
                if let Some(cond) = ctx.lower_expr(&w.test, diagnostics) {
                    let cond_expr = expr_to_bool(cond.expr, cond.ty);
                    let body = lower_pure_stmts(
                        ctx,
                        stmt_as_slice(&w.body),
                        expected_ret,
                        inferred_ret,
                        rest_sids,
                        diagnostics,
                    );
                    out.push(IrPureStmt::While {
                        cond: cond_expr,
                        body,
                    });
                }
            }
            Statement::ForOfStatement(for_of) => {
                if let Some(iter_val) = ctx.lower_expr(&for_of.right, diagnostics) {
                    let item_ty = match iter_val.ty {
                        IrType::List(tid) | IrType::Set(tid) => ctx
                            .ctx
                            .schemas
                            .resolve_type_id(tid)
                            .unwrap_or(IrType::Utf8Str),
                        IrType::Map(_, vid) => ctx
                            .ctx
                            .schemas
                            .resolve_type_id(vid)
                            .unwrap_or(IrType::Utf8Str),
                        _ => IrType::Utf8Str,
                    };
                    let item_var = ctx.alloc_local(item_ty);
                    let mut body = Vec::new();
                    if let ForStatementLeft::VariableDeclaration(vd) = &for_of.left
                        && let Some(decl) = vd.declarations.first()
                    {
                        if let BindingPattern::BindingIdentifier(id) = &decl.id {
                            if let Some(sym) = id.symbol_id.get() {
                                ctx.local_symbols.insert(sym, (item_var, item_ty));
                            }
                        } else {
                            bind_pattern(
                                ctx,
                                &decl.id,
                                IrExpr::Local(item_var),
                                item_ty,
                                rest_sids,
                                None,
                                &mut |dst, ty, expr| {
                                    body.push(IrPureStmt::Let { dst, ty, expr });
                                },
                                diagnostics,
                            );
                        }
                    }
                    let loop_stmts = lower_pure_stmts(
                        ctx,
                        stmt_as_slice(&for_of.body),
                        expected_ret,
                        inferred_ret,
                        rest_sids,
                        diagnostics,
                    );
                    body.extend(loop_stmts);
                    out.push(IrPureStmt::ForEach {
                        item_var,
                        item_ty,
                        iter: iter_val.expr,
                        body,
                    });
                }
            }
            Statement::SwitchStatement(sw) => {
                lower_switch_to_ifs(
                    ctx,
                    sw,
                    diagnostics,
                    &mut out,
                    |c| c,
                    |dst, ty, expr| IrPureStmt::Let { dst, ty, expr },
                    |cond, then_body, else_body| IrPureStmt::If {
                        cond,
                        then_body,
                        else_body,
                    },
                    |expr_ctx, stmts, diags| {
                        lower_pure_stmts(
                            expr_ctx,
                            stmts,
                            expected_ret,
                            inferred_ret,
                            rest_sids,
                            diags,
                        )
                        .into_iter()
                        .filter(|s| !matches!(s, IrPureStmt::Break))
                        .collect()
                    },
                    |_, _| Vec::new(),
                );
            }
            Statement::BreakStatement(_) => out.push(IrPureStmt::Break),
            Statement::ContinueStatement(_) => out.push(IrPureStmt::Continue),
            Statement::ReturnStatement(ret) => {
                if let Some(arg) = &ret.argument {
                    if is_nullish_literal(unwrap_ts_wrappers(arg)) {
                        out.push(IrPureStmt::Return(IrExpr::ConstNull));
                    } else if let Some(val) =
                        ctx.lower_expr_with_expected(arg, expected_ret, diagnostics)
                    {
                        if inferred_ret.is_none() {
                            *inferred_ret = Some(val.ty);
                        }
                        out.push(IrPureStmt::Return(val.expr));
                    }
                }
            }
            Statement::BlockStatement(b) => {
                out.extend(lower_pure_stmts(
                    ctx,
                    &b.body,
                    expected_ret,
                    inferred_ret,
                    rest_sids,
                    diagnostics,
                ));
            }
            _ => {}
        }
    }
    out
}

fn stmt_as_slice<'a>(stmt: &'a Statement<'a>) -> &'a [Statement<'a>] {
    match stmt {
        Statement::BlockStatement(b) => b.body.as_slice(),
        other => std::slice::from_ref(other),
    }
}

fn expr_to_bool(expr: IrExpr, ty: IrType) -> IrExpr {
    if ty == IrType::Bool {
        expr
    } else {
        IrExpr::ToBool(Box::new(expr))
    }
}

fn stmts_terminate_switch_case(stmts: &[Statement<'_>]) -> bool {
    stmts.iter().any(|s| match s {
        Statement::BreakStatement(_)
        | Statement::ReturnStatement(_)
        | Statement::ContinueStatement(_)
        | Statement::ThrowStatement(_) => true,
        Statement::BlockStatement(b) => stmts_terminate_switch_case(&b.body),
        Statement::IfStatement(if_s) => {
            stmts_terminate_switch_case(stmt_as_slice(&if_s.consequent))
                && if_s
                    .alternate
                    .as_ref()
                    .is_some_and(|a| stmts_terminate_switch_case(stmt_as_slice(a)))
        }
        _ => false,
    })
}

fn find_nested_switch_break(stmts: &[Statement<'_>], top_level: bool) -> Option<Span> {
    for stmt in stmts {
        match stmt {
            Statement::BreakStatement(b) if !top_level => return Some(b.span),
            Statement::BlockStatement(b) => {
                if let Some(span) = find_nested_switch_break(&b.body, top_level) {
                    return Some(span);
                }
            }
            Statement::IfStatement(if_s) => {
                if let Some(span) = find_nested_switch_break(stmt_as_slice(&if_s.consequent), false)
                {
                    return Some(span);
                }
                if let Some(alt) = &if_s.alternate
                    && let Some(span) = find_nested_switch_break(stmt_as_slice(alt), false)
                {
                    return Some(span);
                }
            }
            _ => {}
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn lower_switch_to_ifs<'a: 'b, 'b, C, S>(
    ctx: &mut C,
    sw: &'a SwitchStatement<'a>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
    out: &mut Vec<S>,
    expr_ctx_of: impl Fn(&mut C) -> &mut ExprLowerCtx<'a, 'b>,
    make_let: impl FnOnce(LocalId, IrType, IrExpr) -> S,
    mut make_if: impl FnMut(IrExpr, Vec<S>, Vec<S>) -> S,
    mut lower_body: impl FnMut(&mut C, &'a [Statement<'a>], &mut Vec<FrontendDiagnostic>) -> Vec<S>,
    lower_missing_default: impl FnOnce(&mut C, &mut Vec<FrontendDiagnostic>) -> Vec<S>,
) {
    let Some(disc) = expr_ctx_of(ctx).lower_expr(&sw.discriminant, diagnostics) else {
        return;
    };
    let disc_local = expr_ctx_of(ctx).alloc_local(disc.ty);
    out.push(make_let(disc_local, disc.ty, disc.expr));

    let mut default_body: Option<Vec<S>> = None;
    let mut branches: Vec<(IrExpr, Vec<S>)> = Vec::new();
    let mut pending_tests: Vec<IrExpr> = Vec::new();
    let last_case_idx = sw.cases.len().saturating_sub(1);

    for (case_idx, case) in sw.cases.iter().enumerate() {
        if !case.consequent.is_empty() {
            if case_idx < last_case_idx && !stmts_terminate_switch_case(&case.consequent) {
                diagnostics.push(FrontendDiagnostic::from_span(
                    expr_ctx_of(ctx).src,
                    case.span,
                    "E0303",
                    "switch case fallthrough with statements is not supported; add `break` or `return`",
                ));
            }
            if let Some(break_span) = find_nested_switch_break(&case.consequent, true) {
                diagnostics.push(FrontendDiagnostic::from_span(
                    expr_ctx_of(ctx).src,
                    break_span,
                    "E0303",
                    "nested `break` inside `switch` case is not supported",
                ));
            }
        }
        if let Some(test) = &case.test {
            if let Some(tv) =
                expr_ctx_of(ctx).lower_expr_with_expected(test, Some(disc.ty), diagnostics)
            {
                pending_tests.push(IrExpr::BinOp {
                    op: BinOpKind::Eq,
                    lhs: Box::new(IrExpr::Local(disc_local)),
                    rhs: Box::new(coerce_expr_to_type(tv.expr, tv.ty, disc.ty)),
                    ty: IrType::Bool,
                });
            }
            if case.consequent.is_empty() {
                continue;
            }
            let cond = pending_tests.drain(..).reduce(|acc, e| IrExpr::BinOp {
                op: BinOpKind::Or,
                lhs: Box::new(acc),
                rhs: Box::new(e),
                ty: IrType::Bool,
            });
            let stmts = lower_body(ctx, &case.consequent, diagnostics);
            if let Some(c) = cond {
                branches.push((c, stmts));
            }
        } else {
            pending_tests.clear();
            default_body = Some(lower_body(ctx, &case.consequent, diagnostics));
        }
    }

    let mut cur = default_body.unwrap_or_else(|| lower_missing_default(ctx, diagnostics));
    for (cond, then_body) in branches.into_iter().rev() {
        cur = vec![make_if(cond, then_body, cur)];
    }
    out.extend(cur);
}

fn prealloc_rest_schemas(
    pattern: &BindingPattern<'_>,
    ty: IrType,
    schemas: &mut SchemaRegistry<'_>,
    out: &mut HashMap<Span, u16>,
) {
    match pattern {
        BindingPattern::AssignmentPattern(a) => {
            let inner_ty = match ty {
                IrType::Option(oid) => schemas.resolve_type_id(oid).unwrap_or(ty),
                other => other,
            };
            prealloc_rest_schemas(&a.left, inner_ty, schemas, out);
        }
        BindingPattern::ObjectPattern(obj) => {
            let sid = match ty {
                IrType::Struct(sid) => Some(sid),
                IrType::Option(oid) => match schemas.resolve_type_id(oid) {
                    Some(IrType::Struct(sid)) => Some(sid),
                    _ => None,
                },
                _ => None,
            };
            let Some(sid) = sid else {
                return;
            };
            let fields: Vec<(String, IrType)> = schemas
                .get_struct(sid)
                .map_or_default(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty)).collect());
            let mut omitted = HashSet::new();
            for prop in &obj.properties {
                if let Some(key) = property_key_name(&prop.key) {
                    omitted.insert(key.clone());
                    if let Some((_, fty)) = fields.iter().find(|(n, _)| n == &key) {
                        prealloc_rest_schemas(&prop.value, *fty, schemas, out);
                    }
                }
            }
            if obj.rest.is_some()
                && let Some(rest_sid) = schemas.create_rest_struct_schema(sid, &omitted)
            {
                out.insert(obj.span, rest_sid);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for (idx, elem) in arr.elements.iter().enumerate() {
                if let Some(pat) = elem.as_binding_pattern() {
                    let elem_ty = match ty {
                        IrType::Tuple(tid) => schemas
                            .get_tuple(tid)
                            .and_then(|t| t.elements.get(idx).copied())
                            .and_then(|id| schemas.resolve_type_id(id)),
                        IrType::List(eid) => Some(IrType::Option(eid)),
                        _ => None,
                    };
                    if let Some(et) = elem_ty {
                        prealloc_rest_schemas(pat, et, schemas, out);
                    }
                }
            }
        }
        BindingPattern::BindingIdentifier(_) => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_pattern<'a>(
    ctx: &mut ExprLowerCtx<'a, '_>,
    pattern: &'a BindingPattern<'a>,
    base_expr: IrExpr,
    base_ty: IrType,
    rest_sids: &HashMap<Span, u16>,
    mut tracked_locals: Option<&mut Vec<TrackedLocal>>,
    emit_let: &mut impl FnMut(LocalId, IrType, IrExpr),
    diagnostics: &mut Vec<FrontendDiagnostic>,
) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => {
            let dst = ctx.alloc_local(base_ty);
            emit_let(dst, base_ty, base_expr);
            if let Some(sym) = id.symbol_id.get() {
                ctx.local_symbols.insert(sym, (dst, base_ty));
                if let Some(tl) = tracked_locals {
                    tl.push(TrackedLocal {
                        symbol_id: sym,
                        name: id.name.as_str().to_owned(),
                        is_mutable: false,
                        is_ref: false,
                    });
                }
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            let inner_ty = match base_ty {
                IrType::Option(oid) => ctx.ctx.schemas.resolve_type_id(oid).unwrap_or(base_ty),
                other => other,
            };
            let Some(def_val) =
                ctx.lower_expr_with_expected(&assign.right, Some(inner_ty), diagnostics)
            else {
                return;
            };
            let res_ty = if matches!(base_ty, IrType::Option(_)) {
                inner_ty
            } else {
                base_ty
            };
            let coalesced = IrExpr::NullishCoalesce {
                lhs: Box::new(base_expr),
                rhs: Box::new(coerce_expr_to_type(def_val.expr, def_val.ty, res_ty)),
                ty: res_ty,
            };
            bind_pattern(
                ctx,
                &assign.left,
                coalesced,
                res_ty,
                rest_sids,
                tracked_locals,
                emit_let,
                diagnostics,
            );
        }
        BindingPattern::ObjectPattern(obj) => {
            let sid = match base_ty {
                IrType::Struct(sid) => Some(sid),
                IrType::Option(oid) => match ctx.ctx.schemas.resolve_type_id(oid) {
                    Some(IrType::Struct(sid)) => Some(sid),
                    _ => None,
                },
                _ => None,
            };
            let Some(sid) = sid else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    obj.span,
                    "E0303",
                    format!(
                        "cannot destructure non-struct type `{}`",
                        ctx.ctx.schemas.display_type(base_ty),
                    ),
                ));
                return;
            };
            let base_ref = if matches!(base_expr, IrExpr::Props | IrExpr::Local(_)) {
                base_expr
            } else {
                let tmp = ctx.alloc_local(base_ty);
                emit_let(tmp, base_ty, base_expr);
                IrExpr::Local(tmp)
            };
            let fields: Vec<(String, IrType)> = ctx
                .ctx
                .schemas
                .get_struct(sid)
                .map_or_default(|s| s.fields.iter().map(|f| (f.name.clone(), f.ty)).collect());
            let mut consumed = HashSet::new();
            let slot_props: Vec<String> = ctx.ctx.schemas.get_struct_slot_props(sid).to_vec();
            let handler_props: Vec<String> = ctx.ctx.schemas.get_struct_handler_props(sid).to_vec();
            for prop in &obj.properties {
                let Some(key_name) = property_key_name(&prop.key) else {
                    continue;
                };
                consumed.insert(key_name.clone());
                if let Some((f_idx, (_, f_ty))) =
                    fields.iter().enumerate().find(|(_, (n, _))| n == &key_name)
                {
                    let field_expr = IrExpr::Field {
                        base: Box::new(base_ref.clone()),
                        field_idx: f_idx as u16,
                        ty: *f_ty,
                    };
                    bind_pattern(
                        ctx,
                        &prop.value,
                        field_expr,
                        *f_ty,
                        rest_sids,
                        tracked_locals.as_deref_mut(),
                        emit_let,
                        diagnostics,
                    );
                } else if matches!(base_ref, IrExpr::Props)
                    && (handler_props.iter().any(|s| s == &key_name)
                        || parse_event_attr_name(&key_name).is_some())
                    && let BindingPattern::BindingIdentifier(bind_id) = &prop.value
                    && let Some(sym) = bind_id.symbol_id.get()
                {
                    ctx.destructured_handlers.insert(sym, key_name);
                } else if matches!(base_ref, IrExpr::Props)
                    && (slot_props.iter().any(|s| s == &key_name) || key_name == "children")
                    && let BindingPattern::BindingIdentifier(bind_id) = &prop.value
                    && let Some(sym) = bind_id.symbol_id.get()
                {
                    let slot_name = if key_name == "children" {
                        None
                    } else {
                        Some(key_name)
                    };
                    ctx.destructured_slots.insert(sym, slot_name);
                }
            }
            if let Some(rest) = &obj.rest {
                if let Some(&rsid) = rest_sids.get(&obj.span) {
                    let mut rest_fields = Vec::new();
                    for (f_idx, (fname, fty)) in fields.iter().enumerate() {
                        if !consumed.contains(fname) {
                            rest_fields.push(IrExpr::Field {
                                base: Box::new(base_ref.clone()),
                                field_idx: f_idx as u16,
                                ty: *fty,
                            });
                        }
                    }
                    bind_pattern(
                        ctx,
                        &rest.argument,
                        IrExpr::StructLit {
                            schema_id: rsid,
                            fields: rest_fields,
                        },
                        IrType::Struct(rsid),
                        rest_sids,
                        tracked_locals,
                        emit_let,
                        diagnostics,
                    );
                } else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        ctx.src,
                        rest.span,
                        "E0303",
                        "object rest destructuring is only supported on component or `@pure` function parameters",
                    ));
                }
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            if !matches!(
                base_ty,
                IrType::Tuple(_) | IrType::List(_) | IrType::Utf8Str | IrType::TrustedHtml
            ) {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    arr.span,
                    "E0303",
                    format!(
                        "cannot array-destructure non-sequence type `{}`",
                        ctx.ctx.schemas.display_type(base_ty),
                    ),
                ));
                return;
            }
            let base_ref = if matches!(base_expr, IrExpr::Props | IrExpr::Local(_)) {
                base_expr
            } else {
                let tmp = ctx.alloc_local(base_ty);
                emit_let(tmp, base_ty, base_expr);
                IrExpr::Local(tmp)
            };
            for (idx, elem) in arr.elements.iter().enumerate() {
                let Some(pat) = elem.as_binding_pattern() else {
                    continue;
                };
                let elem_ty = match base_ty {
                    IrType::Tuple(tid) => ctx
                        .ctx
                        .schemas
                        .get_tuple(tid)
                        .and_then(|t| t.elements.get(idx).copied())
                        .and_then(|id| ctx.ctx.schemas.resolve_type_id(id)),
                    IrType::List(eid) => Some(IrType::Option(eid)),
                    IrType::Utf8Str | IrType::TrustedHtml => {
                        Some(IrType::Option(ctx.ctx.schemas.intern_type(IrType::Utf8Str)))
                    }
                    _ => None,
                };
                if let Some(et) = elem_ty {
                    let elem_expr = IrExpr::Index {
                        base: Box::new(base_ref.clone()),
                        index: Box::new(IrExpr::ConstI32(idx as i32)),
                        ty: et,
                    };
                    bind_pattern(
                        ctx,
                        pat,
                        elem_expr,
                        et,
                        rest_sids,
                        tracked_locals.as_deref_mut(),
                        emit_let,
                        diagnostics,
                    );
                } else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        ctx.src,
                        pat.span(),
                        "E0303",
                        format!(
                            "destructuring index {idx} is out of bounds for type `{}`",
                            ctx.ctx.schemas.display_type(base_ty),
                        ),
                    ));
                }
            }
            if let Some(rest) = &arr.rest {
                if matches!(base_ty, IrType::List(_)) {
                    let slice_expr = IrExpr::CallBuiltin {
                        op: BuiltinOp::ArrSlice,
                        args: vec![base_ref, IrExpr::ConstI32(arr.elements.len() as i32)],
                        ret_ty: base_ty,
                    };
                    bind_pattern(
                        ctx,
                        &rest.argument,
                        slice_expr,
                        base_ty,
                        rest_sids,
                        tracked_locals,
                        emit_let,
                        diagnostics,
                    );
                } else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        ctx.src,
                        rest.span,
                        "E0303",
                        format!(
                            "array rest destructuring is not supported for type `{}`",
                            ctx.ctx.schemas.display_type(base_ty),
                        ),
                    ));
                }
            }
        }
    }
}

fn lower_assign_or_update(
    expr: &Expression<'_>,
    ctx: &mut ExprLowerCtx<'_, '_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<(LocalId, IrExpr)> {
    match unwrap_parens(expr) {
        Expression::AssignmentExpression(assign) => {
            let AssignmentTarget::AssignmentTargetIdentifier(id) = &assign.left else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    assign.span,
                    "E0303",
                    "only simple identifier assignment targets are supported in SSR / `@pure`",
                ));
                return None;
            };
            let sym = ctx.resolve_ident_symbol(id)?;
            let Some(&(dst, dst_ty)) = ctx.local_symbols.get(&sym) else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    assign.span,
                    "E0303",
                    format!(
                        "cannot assign to `{}` in synchronous view or `@pure`",
                        id.name
                    ),
                ));
                return None;
            };
            let rhs = ctx.lower_expr_with_expected(&assign.right, Some(dst_ty), diagnostics)?;
            let next_expr = match assign.operator {
                AssignmentOperator::Assign => coerce_expr_to_type(rhs.expr, rhs.ty, dst_ty),
                AssignmentOperator::Addition if dst_ty == IrType::Utf8Str => {
                    IrExpr::StrConcat(vec![IrExpr::Local(dst), rhs.expr])
                }
                op => {
                    let bin_op = match op {
                        AssignmentOperator::Addition => BinOpKind::Add,
                        AssignmentOperator::Subtraction => BinOpKind::Sub,
                        AssignmentOperator::Multiplication => BinOpKind::Mul,
                        AssignmentOperator::Division => BinOpKind::Div,
                        AssignmentOperator::Remainder => BinOpKind::Rem,
                        AssignmentOperator::Exponential => BinOpKind::Pow,
                        AssignmentOperator::BitwiseAnd => BinOpKind::BitAnd,
                        AssignmentOperator::BitwiseOR => BinOpKind::BitOr,
                        AssignmentOperator::BitwiseXOR => BinOpKind::BitXor,
                        AssignmentOperator::ShiftLeft => BinOpKind::Shl,
                        AssignmentOperator::ShiftRight => BinOpKind::Shr,
                        AssignmentOperator::ShiftRightZeroFill => BinOpKind::UShr,
                        _ => {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                ctx.src,
                                assign.span,
                                "E0303",
                                "unsupported compound assignment operator",
                            ));
                            return None;
                        }
                    };
                    IrExpr::BinOp {
                        op: bin_op,
                        lhs: Box::new(IrExpr::Local(dst)),
                        rhs: Box::new(coerce_expr_to_type(rhs.expr, rhs.ty, dst_ty)),
                        ty: dst_ty,
                    }
                }
            };
            Some((dst, next_expr))
        }
        Expression::UpdateExpression(upd) => {
            let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = &upd.argument else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    upd.span,
                    "E0303",
                    "only simple identifier update targets are supported in SSR / `@pure`",
                ));
                return None;
            };
            let sym = ctx.resolve_ident_symbol(id)?;
            let Some(&(dst, dst_ty)) = ctx.local_symbols.get(&sym) else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    ctx.src,
                    upd.span,
                    "E0303",
                    format!("cannot update `{}` in synchronous view or `@pure`", id.name),
                ));
                return None;
            };
            let op = match upd.operator {
                UpdateOperator::Increment => BinOpKind::Add,
                UpdateOperator::Decrement => BinOpKind::Sub,
            };
            let one = match dst_ty {
                IrType::I32 => IrExpr::ConstI32(1),
                IrType::I64 => IrExpr::ConstI64(1),
                _ => IrExpr::ConstF64(1.0),
            };
            Some((
                dst,
                IrExpr::BinOp {
                    op,
                    lhs: Box::new(IrExpr::Local(dst)),
                    rhs: Box::new(one),
                    ty: dst_ty,
                },
            ))
        }
        _ => None,
    }
}

struct PendingSignal<'a> {
    symbol_id: SymbolId,
    name: String,
    store_field: Option<String>,
    decl_idx: u16,
    init_expr: &'a Expression<'a>,
    explicit_ty: Option<IrType>,
}

struct PendingComputed<'a> {
    symbol_id: SymbolId,
    name: String,
    decl_idx: u16,
    fn_expr: &'a Expression<'a>,
    span: Span,
    is_async: bool,
    is_fn_expr: bool,
}

struct PendingLazy {
    symbol_id: SymbolId,
    span: Span,
    is_async: bool,
}

struct PendingHook {
    kind: ClientChunkKind,
    span: Span,
    is_async: bool,
    trigger: Option<String>,
}

struct ComponentBodyDecls<'a> {
    pending_signals: Vec<PendingSignal<'a>>,
    pending_computeds: Vec<PendingComputed<'a>>,
    pending_lazies: Vec<PendingLazy>,
    pending_hooks: Vec<PendingHook>,
    decl_tracked_signals: Vec<TrackedSignal>,
    tracked_locals: Vec<TrackedLocal>,
    pure_const_stmts: Vec<(SymbolId, String, &'a Expression<'a>, Option<IrType>)>,
    deferred_pattern_syms: Vec<SymbolId>,
    deferred_const_types: HashMap<SymbolId, IrType>,
    next_decl_idx: u16,
}

pub(super) fn lower_component(
    comp_idx: usize,
    ctx: &mut LowerGraphCtx<'_>,
    emit: &mut LowerEmitState,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> IrComponent {
    let comp_chunks_start = emit.chunks.entries.len();

    if let Some(expr_body) = ctx.components[comp_idx].fn_ast.arrow_expr_body() {
        let mut rest_sids: HashMap<Span, u16> = HashMap::new();
        {
            let comp = &ctx.components[comp_idx];
            if let Some(first_param) = comp.fn_ast.params().items.first() {
                let props_ty = comp.props_type;
                let pat = &first_param.pattern;
                prealloc_rest_schemas(pat, props_ty, &mut ctx.schemas, &mut rest_sids);
            }
        }
        let comp = &ctx.components[comp_idx];
        let module = &ctx.parsed[comp.module_id.0];
        let mut expr_ctx = ExprLowerCtx::new_component(ctx, comp);
        let mut tracked_locals = Vec::new();
        let mut body = Vec::new();
        bind_component_props_param(
            comp,
            &mut expr_ctx,
            &rest_sids,
            &mut body,
            &mut tracked_locals,
            diagnostics,
        );
        let root_scope = ScopeSlotId(0);
        body.push(SsrInstr::EncodeScope {
            dst_scope: root_scope,
            parent_scope: None,
            schema_id: Some(comp.schema_id),
            captures: vec![IrExpr::Props],
            signals: Vec::new(),
        });
        let mut jsx_ctx = JsxLowerCtx::new(
            ctx,
            comp,
            &mut expr_ctx,
            emit,
            JsxLowerInit {
                next_node: 0,
                next_scope: 1,
                next_sig: 0,
                root_scope,
                mount_syms: Vec::new(),
                mount_trigger: None,
                mount_node: None,
                tracked_signals: Vec::new(),
                signal_types: HashMap::new(),
                tracked_locals,
                shared_mount_locals: HashSet::new(),
                lazy_handlers: HashMap::new(),
            },
        );
        jsx_ctx.lower_return_expr(expr_body, root_scope, &mut body, diagnostics);
        let has_slot = jsx_ctx.slot_count > 0;
        let named_slots: Vec<String> = jsx_ctx.named_slots.into_iter().collect();
        let prop_sig_fields: Vec<u16> = jsx_ctx.reactive_prop_fields.into_iter().collect();
        let handler_props: Vec<String> = jsx_ctx.handler_props.into_iter().collect();
        let bound_refs = std::mem::take(&mut jsx_ctx.bound_refs);
        attach_ref_bindings(
            &mut emit.chunks.entries[comp_chunks_start..],
            &bound_refs,
            &module.semantic,
        );
        emit.chunks
            .finalize_component_chunks(comp_chunks_start, &mut body);
        return IrComponent {
            name: comp.name.clone(),
            schema_id: comp.schema_id,
            props_type: comp.props_type,
            locals: expr_ctx.locals,
            body,
            has_slot,
            named_slots,
            prop_sig_fields,
            handler_props,
        };
    }

    let module_id = ctx.components[comp_idx].module_id;
    let stmts = ctx.components[comp_idx].fn_ast.body_stmts().unwrap_or(&[]);
    let module = &ctx.parsed[module_id.0];
    let src = &ctx.graph.modules[module_id.0];
    let mut decls = collect_component_body(module, src, stmts, &mut ctx.schemas, diagnostics);

    let mut rest_sids: HashMap<Span, u16> = HashMap::new();
    {
        let comp = &ctx.components[comp_idx];
        if let Some(first_param) = comp.fn_ast.params().items.first() {
            let props_ty = comp.props_type;
            let pat = &first_param.pattern;
            prealloc_rest_schemas(pat, props_ty, &mut ctx.schemas, &mut rest_sids);
        }
    }

    let comp = &ctx.components[comp_idx];
    let mut expr_ctx = ExprLowerCtx::new_component(ctx, comp);
    let mut body: Vec<SsrInstr> = Vec::new();
    bind_component_props_param(
        comp,
        &mut expr_ctx,
        &rest_sids,
        &mut body,
        &mut decls.tracked_locals,
        diagnostics,
    );

    let shared_mount_locals = compute_component_shared_mount_locals(module, stmts, &decls);

    let mut handled_syms: HashSet<SymbolId> = HashSet::new();
    for s in &decls.pending_signals {
        handled_syms.insert(s.symbol_id);
    }
    for c in &decls.pending_computeds {
        handled_syms.insert(c.symbol_id);
    }
    for l in &decls.pending_lazies {
        handled_syms.insert(l.symbol_id);
    }
    for t in &decls.tracked_locals {
        if t.is_ref {
            handled_syms.insert(t.symbol_id);
        }
    }

    let (tracked_signals, signal_types, all_sig_slots, hoisted_const_syms) =
        lower_signals_and_computeds(
            comp,
            &mut decls,
            &shared_mount_locals,
            &mut expr_ctx,
            emit,
            &mut body,
            diagnostics,
        );
    handled_syms.extend(hoisted_const_syms);

    let (mount_syms, mount_trigger, lazy_handlers) = lower_hooks_and_lazies(
        comp,
        ctx,
        module,
        src,
        &decls,
        &tracked_signals,
        &signal_types,
        &shared_mount_locals,
        emit,
    );

    let next_sig = all_sig_slots.len() as u32;
    let root_scope = ScopeSlotId(0);
    body.push(SsrInstr::EncodeScope {
        dst_scope: root_scope,
        parent_scope: None,
        schema_id: Some(comp.schema_id),
        captures: vec![IrExpr::Props],
        signals: all_sig_slots,
    });

    let (next_node, prealloc_mount_node) = if mount_syms.is_empty() {
        (0, None)
    } else {
        let mount_node = NodeSlotId(0);
        body.push(SsrInstr::AllocNodeId { dst: mount_node });
        (1, Some(mount_node))
    };

    let client_hook_spans: Vec<Span> = decls
        .pending_hooks
        .iter()
        .map(|h| h.span)
        .chain(decls.pending_lazies.iter().map(|l| l.span))
        .collect();

    let deferred_const_types = std::mem::take(&mut decls.deferred_const_types);

    let mut jsx_ctx = JsxLowerCtx::new(
        ctx,
        comp,
        &mut expr_ctx,
        emit,
        JsxLowerInit {
            next_node,
            next_scope: 1,
            next_sig,
            root_scope,
            mount_syms,
            mount_trigger,
            mount_node: prealloc_mount_node,
            tracked_signals,
            signal_types,
            tracked_locals: decls.tracked_locals,
            shared_mount_locals,
            lazy_handlers,
        },
    );
    ComponentStmtCtx {
        jsx_ctx: &mut jsx_ctx,
        current_scope: root_scope,
        handled_syms: &handled_syms,
        deferred_const_types: &deferred_const_types,
        client_hook_spans: &client_hook_spans,
        rest_sids: &rest_sids,
    }
    .lower_stmts(stmts, &mut body, diagnostics);
    jsx_ctx.ensure_mount_anchor(&mut body);

    let has_slot = jsx_ctx.slot_count > 0;
    let named_slots: Vec<String> = jsx_ctx.named_slots.into_iter().collect();
    let prop_sig_fields: Vec<u16> = jsx_ctx.reactive_prop_fields.into_iter().collect();
    let handler_props: Vec<String> = jsx_ctx.handler_props.into_iter().collect();
    let bound_refs = std::mem::take(&mut jsx_ctx.bound_refs);

    attach_ref_bindings(
        &mut emit.chunks.entries[comp_chunks_start..],
        &bound_refs,
        &module.semantic,
    );
    emit.chunks
        .finalize_component_chunks(comp_chunks_start, &mut body);

    IrComponent {
        name: comp.name.clone(),
        schema_id: comp.schema_id,
        props_type: comp.props_type,
        locals: expr_ctx.locals,
        body,
        has_slot,
        named_slots,
        prop_sig_fields,
        handler_props,
    }
}

fn collect_component_body<'a>(
    module: &'a ParsedModule<'a>,
    src: &ModuleSource<'_>,
    stmts: &'a [Statement<'a>],
    schemas: &mut SchemaRegistry<'a>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> ComponentBodyDecls<'a> {
    let mut pending_signals: Vec<PendingSignal<'a>> = Vec::new();
    let mut pending_computeds: Vec<PendingComputed<'a>> = Vec::new();
    let mut pending_lazies: Vec<PendingLazy> = Vec::new();
    let mut pending_hooks: Vec<PendingHook> = Vec::new();
    let mut decl_tracked_signals: Vec<TrackedSignal> = Vec::new();
    let mut tracked_locals: Vec<TrackedLocal> = Vec::new();
    let mut pure_const_stmts: Vec<(SymbolId, String, &'a Expression<'a>, Option<IrType>)> =
        Vec::new();
    let mut deferred_pattern_syms: Vec<SymbolId> = Vec::new();
    let mut next_decl_idx: u16 = 0;

    for stmt in stmts {
        match stmt {
            Statement::VariableDeclaration(var_decl) => {
                let is_mutable = matches!(
                    var_decl.kind,
                    VariableDeclarationKind::Let | VariableDeclarationKind::Var
                );
                for d in &var_decl.declarations {
                    let BindingPattern::BindingIdentifier(id) = &d.id else {
                        let mut bound = Vec::new();
                        collect_binding_symbols(&d.id, &mut bound);
                        for (sym, name) in bound {
                            deferred_pattern_syms.push(sym);
                            tracked_locals.push(TrackedLocal {
                                symbol_id: sym,
                                name,
                                is_mutable,
                                is_ref: false,
                            });
                        }
                        continue;
                    };
                    let Some(sym) = id.symbol_id.get() else {
                        continue;
                    };
                    let Some(init) = &d.init else {
                        tracked_locals.push(TrackedLocal {
                            symbol_id: sym,
                            name: id.name.as_str().to_owned(),
                            is_mutable,
                            is_ref: false,
                        });
                        continue;
                    };

                    if let Some(call_kind) = classify_kelva_call(module, init) {
                        match call_kind {
                            KelvaCallKind::Signal(call) => {
                                let explicit_ty = call
                                    .type_arguments
                                    .as_ref()
                                    .and_then(|ta| ta.params.first())
                                    .and_then(|ts| {
                                        schemas.resolve_ts_type(
                                            module.id,
                                            ts,
                                            Some(id.name.as_str()),
                                            diagnostics,
                                        )
                                    });
                                if let Some(arg) =
                                    call.arguments.first().and_then(Argument::as_expression)
                                {
                                    let explicit_ty = explicit_ty.or_else(|| {
                                        if let Expression::TSAsExpression(ts_as) =
                                            unwrap_parens(arg)
                                        {
                                            schemas.resolve_ts_type(
                                                module.id,
                                                &ts_as.type_annotation,
                                                Some(id.name.as_str()),
                                                diagnostics,
                                            )
                                        } else {
                                            None
                                        }
                                    });
                                    let decl_idx = next_decl_idx;
                                    next_decl_idx += 1;
                                    let sig_name = id.name.as_str().to_owned();
                                    decl_tracked_signals.push(TrackedSignal {
                                        local_sig_idx: decl_idx,
                                        symbol_id: sym,
                                        name: sig_name.clone(),
                                        field_name: None,
                                    });
                                    pending_signals.push(PendingSignal {
                                        symbol_id: sym,
                                        name: sig_name,
                                        store_field: None,
                                        decl_idx,
                                        init_expr: arg,
                                        explicit_ty,
                                    });
                                } else {
                                    diagnostics.push(FrontendDiagnostic::from_span(
                                        src,
                                        call.span,
                                        "E0303",
                                        "`signal()` requires an initial value argument",
                                    ));
                                }
                            }
                            KelvaCallKind::Store(call) => {
                                let mut field_types: HashMap<String, IrType> = HashMap::new();
                                if let Some(ts) = call
                                    .type_arguments
                                    .as_ref()
                                    .and_then(|ta| ta.params.first())
                                    && let Some(IrType::Struct(sid)) = schemas.resolve_ts_type(
                                        module.id,
                                        ts,
                                        Some(id.name.as_str()),
                                        diagnostics,
                                    )
                                    && let Some(schema) = schemas.get_struct(sid)
                                {
                                    for field in &schema.fields {
                                        field_types.insert(field.name.clone(), field.ty);
                                    }
                                }
                                let Some(arg) =
                                    call.arguments.first().and_then(Argument::as_expression)
                                else {
                                    diagnostics.push(FrontendDiagnostic::from_span(
                                        src,
                                        call.span,
                                        "E0303",
                                        "`store()` requires an initial object literal argument",
                                    ));
                                    continue;
                                };
                                let Expression::ObjectExpression(obj) = unwrap_ts_wrappers(arg)
                                else {
                                    diagnostics.push(
                                        FrontendDiagnostic::from_span(
                                            src,
                                            arg.span(),
                                            "E0303",
                                            "`store()` initializer must be an inline object literal",
                                        )
                                        .with_help(
                                            "pass an object literal such as `store({ count: 0, label: \"\" })`",
                                        ),
                                    );
                                    continue;
                                };
                                let store_name = id.name.as_str().to_owned();
                                for prop in &obj.properties {
                                    match prop {
                                        ObjectPropertyKind::ObjectProperty(p) => {
                                            let Some(field_name) = property_key_name(&p.key) else {
                                                diagnostics.push(FrontendDiagnostic::from_span(
                                                    src,
                                                    p.span,
                                                    "E0303",
                                                    "`store()` property key must be a static identifier or string literal",
                                                ));
                                                continue;
                                            };
                                            let decl_idx = next_decl_idx;
                                            next_decl_idx += 1;
                                            let explicit_ty = field_types
                                                .get(&field_name)
                                                .copied()
                                                .or_else(|| {
                                                    if let Expression::TSAsExpression(ts_as) =
                                                        unwrap_parens(&p.value)
                                                    {
                                                        schemas.resolve_ts_type(
                                                            module.id,
                                                            &ts_as.type_annotation,
                                                            Some(field_name.as_str()),
                                                            diagnostics,
                                                        )
                                                    } else {
                                                        None
                                                    }
                                                });
                                            decl_tracked_signals.push(TrackedSignal {
                                                local_sig_idx: decl_idx,
                                                symbol_id: sym,
                                                name: store_name.clone(),
                                                field_name: Some(field_name.clone()),
                                            });
                                            pending_signals.push(PendingSignal {
                                                symbol_id: sym,
                                                name: store_name.clone(),
                                                store_field: Some(field_name),
                                                decl_idx,
                                                init_expr: &p.value,
                                                explicit_ty,
                                            });
                                        }
                                        other => {
                                            diagnostics.push(FrontendDiagnostic::from_span(
                                                src,
                                                other.span(),
                                                "E0303",
                                                "`store()` properties must be static key-value pairs without spreads or computed keys",
                                            ));
                                        }
                                    }
                                }
                            }
                            KelvaCallKind::Computed(call) => {
                                if let Some(arg) =
                                    call.arguments.first().and_then(Argument::as_expression)
                                {
                                    let decl_idx = next_decl_idx;
                                    next_decl_idx += 1;
                                    let comp_name = id.name.as_str().to_owned();
                                    decl_tracked_signals.push(TrackedSignal {
                                        local_sig_idx: decl_idx,
                                        symbol_id: sym,
                                        name: comp_name.clone(),
                                        field_name: None,
                                    });
                                    pending_computeds.push(PendingComputed {
                                        symbol_id: sym,
                                        name: comp_name,
                                        decl_idx,
                                        fn_expr: arg,
                                        span: arg.span(),
                                        is_async: is_expr_async(arg),
                                        is_fn_expr: true,
                                    });
                                } else {
                                    diagnostics.push(FrontendDiagnostic::from_span(
                                        src,
                                        call.span,
                                        "E0303",
                                        "`computed()` requires a callback argument",
                                    ));
                                }
                            }
                            KelvaCallKind::Ref => {
                                tracked_locals.push(TrackedLocal {
                                    symbol_id: sym,
                                    name: id.name.as_str().to_owned(),
                                    is_mutable: true,
                                    is_ref: true,
                                });
                            }
                            KelvaCallKind::Lazy(call) => {
                                if let Some(arg) =
                                    call.arguments.first().and_then(Argument::as_expression)
                                {
                                    pending_lazies.push(PendingLazy {
                                        symbol_id: sym,
                                        span: arg.span(),
                                        is_async: is_expr_async(arg),
                                    });
                                } else {
                                    diagnostics.push(FrontendDiagnostic::from_span(
                                        src,
                                        call.span,
                                        "E0303",
                                        "`lazy$()` requires a handler function argument",
                                    ));
                                }
                            }
                            KelvaCallKind::Mount(_) | KelvaCallKind::Effect(_) => {}
                        }
                    } else if is_mutable {
                        tracked_locals.push(TrackedLocal {
                            symbol_id: sym,
                            name: id.name.as_str().to_owned(),
                            is_mutable: true,
                            is_ref: false,
                        });
                    } else {
                        let explicit_ty = d.type_annotation.as_deref().and_then(|ann| {
                            schemas.resolve_ts_type(
                                module.id,
                                &ann.type_annotation,
                                Some(id.name.as_str()),
                                diagnostics,
                            )
                        });
                        pure_const_stmts.push((
                            sym,
                            id.name.as_str().to_owned(),
                            init,
                            explicit_ty,
                        ));
                    }
                }
            }
            Statement::ExpressionStatement(es) => {
                let hook =
                    classify_kelva_call(module, &es.expression).and_then(
                        |call_kind| match call_kind {
                            KelvaCallKind::Mount(call) => Some((ClientChunkKind::MountHook, call)),
                            KelvaCallKind::Effect(call) => {
                                Some((ClientChunkKind::EffectHook, call))
                            }
                            _ => None,
                        },
                    );
                if let Some((kind, call)) = hook {
                    if let Some(arg) = call.arguments.first().and_then(Argument::as_expression) {
                        let trigger = call
                            .arguments
                            .get(1)
                            .and_then(Argument::as_expression)
                            .and_then(|opt| extract_mount_trigger(src, opt, diagnostics));
                        pending_hooks.push(PendingHook {
                            kind,
                            span: arg.span(),
                            is_async: is_expr_async(arg),
                            trigger,
                        });
                    } else {
                        let fn_name = if kind == ClientChunkKind::MountHook {
                            "onMountClient"
                        } else {
                            "effectClient"
                        };
                        diagnostics.push(FrontendDiagnostic::from_span(
                            src,
                            call.span,
                            "E0303",
                            format!("`{fn_name}()` requires a callback argument"),
                        ));
                    }
                } else if !matches!(
                    unwrap_parens(&es.expression),
                    Expression::AssignmentExpression(_) | Expression::UpdateExpression(_)
                ) {
                    diagnostics.push(
                        FrontendDiagnostic::from_span(
                            src,
                            es.span,
                            "E0303",
                            "expression statement is not supported at the top level of a component body",
                        )
                        .with_help(
                            "move client side effects into `onMountClient(...)` or `effectClient(...)`",
                        ),
                    );
                }
            }
            Statement::ReturnStatement(_)
            | Statement::IfStatement(_)
            | Statement::SwitchStatement(_)
            | Statement::BlockStatement(_)
            | Statement::EmptyStatement(_)
            | Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_) => {}
            other => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    other.span(),
                    "E0303",
                    "statement is not supported at the top level of a component body; use JSX conditionals or `@pure` helpers",
                ));
            }
        }
    }

    ComponentBodyDecls {
        pending_signals,
        pending_computeds,
        pending_lazies,
        pending_hooks,
        decl_tracked_signals,
        tracked_locals,
        pure_const_stmts,
        deferred_pattern_syms,
        deferred_const_types: HashMap::new(),
        next_decl_idx,
    }
}

fn compute_component_shared_mount_locals(
    module: &ParsedModule<'_>,
    stmts: &[Statement<'_>],
    decls: &ComponentBodyDecls<'_>,
) -> HashSet<SymbolId> {
    let mut mount_spans: Vec<Span> = decls
        .pending_hooks
        .iter()
        .filter(|h| h.kind == ClientChunkKind::MountHook)
        .map(|h| h.span)
        .collect();
    let mut handler_spans: Vec<Span> = decls.pending_lazies.iter().map(|l| l.span).collect();
    for h in &decls.pending_hooks {
        if h.kind == ClientChunkKind::EffectHook {
            handler_spans.push(h.span);
        }
    }
    collect_stmt_event_spans(stmts, &mut handler_spans);
    if mount_spans.is_empty() {
        for h in &decls.pending_hooks {
            if h.kind == ClientChunkKind::EffectHook {
                mount_spans.push(h.span);
            }
        }
    }

    compute_shared_mount_locals(
        &module.semantic,
        &decls.tracked_locals,
        &mount_spans,
        &handler_spans,
    )
}

fn lower_signals_and_computeds<'a>(
    comp: &DiscoveredComponent<'a>,
    decls: &mut ComponentBodyDecls<'a>,
    shared_mount_locals: &HashSet<SymbolId>,
    expr_ctx: &mut ExprLowerCtx<'a, '_>,
    emit: &mut LowerEmitState,
    body: &mut Vec<SsrInstr>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> (
    Vec<TrackedSignal>,
    HashMap<u16, IrType>,
    Vec<SigSlotId>,
    HashSet<SymbolId>,
) {
    let module = expr_ctx.module;
    let src = expr_ctx.src;
    let mut all_sig_slots: Vec<SigSlotId> = Vec::new();
    let mut signal_types: HashMap<u16, IrType> = HashMap::new();
    let mut hoisted_const_syms: HashSet<SymbolId> = HashSet::new();

    let mutable_local_syms: Vec<SymbolId> = decls
        .tracked_locals
        .iter()
        .filter(|t| t.is_mutable)
        .map(|t| t.symbol_id)
        .collect();
    let mut deferred_const_syms: HashSet<SymbolId> =
        decls.deferred_pattern_syms.iter().copied().collect();

    let mut pre_signal_consts: Vec<(SymbolId, String, &'a Expression<'a>, Option<IrType>)> =
        Vec::new();
    let mut signal_derived_consts: Vec<(SymbolId, String, &'a Expression<'a>)> = Vec::new();
    let mut reactive_const_syms: HashSet<SymbolId> = HashSet::new();

    for (sym, name, init_expr, explicit_ty) in std::mem::take(&mut decls.pure_const_stmts) {
        let span = init_expr.span();
        let refs_signal = decls
            .decl_tracked_signals
            .iter()
            .any(|sig| signal_referenced_in_span(&module.semantic, sig, span))
            || reactive_const_syms
                .iter()
                .any(|&rsym| symbol_referenced_in_span(&module.semantic, rsym, span));
        if refs_signal {
            reactive_const_syms.insert(sym);
            hoisted_const_syms.insert(sym);
            signal_derived_consts.push((sym, name, init_expr));
        } else {
            let refs_deferred_or_mutable = mutable_local_syms
                .iter()
                .any(|&msym| symbol_referenced_in_span(&module.semantic, msym, span))
                || deferred_const_syms
                    .iter()
                    .any(|&dsym| symbol_referenced_in_span(&module.semantic, dsym, span));
            if refs_deferred_or_mutable {
                deferred_const_syms.insert(sym);
                if let Some(ty) = explicit_ty {
                    decls.deferred_const_types.insert(sym, ty);
                }
                decls.tracked_locals.push(TrackedLocal {
                    symbol_id: sym,
                    name,
                    is_mutable: false,
                    is_ref: false,
                });
            } else {
                hoisted_const_syms.insert(sym);
                pre_signal_consts.push((sym, name, init_expr, explicit_ty));
            }
        }
    }

    for (sym, name, init_expr, explicit_ty) in pre_signal_consts {
        if let Some(val) = expr_ctx.lower_expr_with_expected(init_expr, explicit_ty, diagnostics) {
            let dst = expr_ctx.alloc_local(val.ty);
            expr_ctx.local_symbols.insert(sym, (dst, val.ty));
            body.push(SsrInstr::Let {
                dst,
                ty: val.ty,
                expr: val.expr,
            });
            decls.tracked_locals.push(TrackedLocal {
                symbol_id: sym,
                name,
                is_mutable: false,
                is_ref: false,
            });
        }
    }

    for (sym, name, init_expr) in signal_derived_consts {
        let decl_idx = decls.next_decl_idx;
        decls.next_decl_idx += 1;
        decls.decl_tracked_signals.push(TrackedSignal {
            local_sig_idx: decl_idx,
            symbol_id: sym,
            name: name.clone(),
            field_name: None,
        });
        decls.pending_computeds.push(PendingComputed {
            symbol_id: sym,
            name,
            decl_idx,
            fn_expr: init_expr,
            span: init_expr.span(),
            is_async: false,
            is_fn_expr: false,
        });
    }

    let mut comp_dep_graph: Vec<(u16, Vec<u16>)> =
        Vec::with_capacity(decls.pending_computeds.len());
    let mut comp_by_decl: HashMap<u16, &PendingComputed<'a>> = HashMap::new();
    let mut comp_captured_locals: HashMap<u16, Vec<String>> = HashMap::new();
    for pc in &decls.pending_computeds {
        let caps = classify_closure_captures(
            &module.semantic,
            pc.span,
            &decls.decl_tracked_signals,
            &decls.tracked_locals,
            shared_mount_locals,
            &[],
            false,
        );
        comp_dep_graph.push((pc.decl_idx, caps.captured_signals));
        comp_captured_locals.insert(pc.decl_idx, caps.captured_locals);
        comp_by_decl.insert(pc.decl_idx, pc);
    }

    let topo_order = match topo_sort_computed(&comp_dep_graph) {
        Ok(order) => order,
        Err(cyclic) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                comp.fn_ast.span(),
                "E0305",
                format!(
                    "cyclic `computed()` dependency detected in component `{}` (signal indices: {cyclic:?})",
                    comp.name
                ),
            ));
            decls.pending_computeds.iter().map(|c| c.decl_idx).collect()
        }
    };

    let deps_by_decl: HashMap<u16, Vec<u16>> = comp_dep_graph.into_iter().collect();

    let mut decl_to_final_slot: HashMap<u16, SigSlotId> = HashMap::new();
    let mut tracked_signals: Vec<TrackedSignal> =
        Vec::with_capacity(decls.pending_signals.len() + decls.pending_computeds.len());

    for (idx, sig) in decls.pending_signals.iter().enumerate() {
        let slot = SigSlotId(idx as u32);
        decl_to_final_slot.insert(sig.decl_idx, slot);
        tracked_signals.push(TrackedSignal {
            local_sig_idx: idx as u16,
            symbol_id: sig.symbol_id,
            name: sig.name.clone(),
            field_name: sig.store_field.clone(),
        });
    }
    for (pos, &comp_decl_idx) in topo_order.iter().enumerate() {
        if let Some(pc) = comp_by_decl.get(&comp_decl_idx) {
            let final_idx = decls.pending_signals.len() + pos;
            let slot = SigSlotId(final_idx as u32);
            decl_to_final_slot.insert(pc.decl_idx, slot);
            tracked_signals.push(TrackedSignal {
                local_sig_idx: final_idx as u16,
                symbol_id: pc.symbol_id,
                name: pc.name.clone(),
                field_name: None,
            });
        }
    }

    for (idx, sig) in decls.pending_signals.iter().enumerate() {
        let lowered = if is_nullish_literal(unwrap_ts_wrappers(sig.init_expr))
            && let Some(explicit_ty) = sig.explicit_ty
        {
            LoweredExpr::plain(IrExpr::ConstNull, explicit_ty)
        } else {
            let expected = sig.explicit_ty.map(|ty| match ty {
                IrType::Option(inner_id) => {
                    expr_ctx.ctx.schemas.resolve_type_id(inner_id).unwrap_or(ty)
                }
                other => other,
            });
            expr_ctx
                .lower_expr_with_expected(sig.init_expr, expected, diagnostics)
                .unwrap_or_else(|| LoweredExpr::plain(IrExpr::ConstI32(0), IrType::I32))
        };
        let ty = sig.explicit_ty.unwrap_or(lowered.ty);
        let init_expr = if let IrType::Option(inner_id) = ty
            && !matches!(lowered.expr, IrExpr::ConstNull)
            && !matches!(lowered.ty, IrType::Option(_))
            && let Some(inner_ty) = expr_ctx.ctx.schemas.resolve_type_id(inner_id)
        {
            coerce_expr_to_type(lowered.expr, lowered.ty, inner_ty)
        } else {
            coerce_expr_to_type(lowered.expr, lowered.ty, ty)
        };
        let val_local = expr_ctx.alloc_local(ty);
        let slot = SigSlotId(idx as u32);
        body.push(SsrInstr::Let {
            dst: val_local,
            ty,
            expr: init_expr,
        });
        body.push(SsrInstr::AllocSignal {
            dst: slot,
            ty,
            init: IrExpr::Local(val_local),
        });
        signal_types.insert(slot.0 as u16, ty);
        all_sig_slots.push(slot);
        let sig_info = SignalInfo {
            slot,
            val_local,
            ty,
            symbol_id: sig.symbol_id,
        };
        if let Some(field_name) = &sig.store_field {
            expr_ctx
                .stores
                .entry(sig.symbol_id)
                .or_default()
                .insert(field_name.clone(), sig_info);
        } else {
            expr_ctx.signals.insert(sig.symbol_id, sig_info);
        }
    }

    for comp_decl_idx in topo_order {
        let Some(pc) = comp_by_decl.get(&comp_decl_idx) else {
            continue;
        };
        let lowered =
            lower_computed_body(expr_ctx, pc.fn_expr, body, diagnostics).unwrap_or_else(|| {
                LoweredExpr::plain(IrExpr::ConstStr(String::new()), IrType::Utf8Str)
            });
        let val_local = expr_ctx.alloc_local(lowered.ty);
        let slot = decl_to_final_slot
            .get(&pc.decl_idx)
            .copied()
            .unwrap_or(SigSlotId(all_sig_slots.len() as u32));
        all_sig_slots.push(slot);

        body.push(SsrInstr::Let {
            dst: val_local,
            ty: lowered.ty,
            expr: lowered.expr,
        });
        body.push(SsrInstr::AllocSignal {
            dst: slot,
            ty: lowered.ty,
            init: IrExpr::Local(val_local),
        });
        signal_types.insert(slot.0 as u16, lowered.ty);

        let raw_decl_deps = deps_by_decl.get(&pc.decl_idx).cloned().unwrap_or_default();
        let mut final_dep_indices: BTreeSet<u16> = BTreeSet::new();
        for d in raw_decl_deps {
            if let Some(&dep_slot) = decl_to_final_slot.get(&d)
                && dep_slot != slot
            {
                final_dep_indices.insert(dep_slot.0 as u16);
            }
        }
        let captured_dep_indices: Vec<u16> = final_dep_indices.into_iter().collect();
        let dep_slots: Vec<SigSlotId> = captured_dep_indices
            .iter()
            .map(|&idx| SigSlotId(u32::from(idx)))
            .collect();

        let captured_locals = comp_captured_locals
            .remove(&pc.decl_idx)
            .unwrap_or_default();
        let (signal_names, store_bindings) =
            build_signal_chunk_meta(&captured_dep_indices, &tracked_signals);
        let (imports, module_decls) = expr_ctx.ctx.collect_chunk_deps(module, src.source, pc.span);

        let uses_kbp_runtime = detect_kbp_runtime_usage(src.source, pc.span, &captured_dep_indices);
        let (needs_complex_kbp, needs_schemas) =
            compute_signals_kbp_needs(&captured_dep_indices, &signal_types, &expr_ctx.ctx.schemas);

        let spec = ChunkSpec {
            source_file: &src.display_path,
            component_name: &comp.name,
            kind: ClientChunkKind::ComputedFn,
            span: pc.span,
            captured_signals: captured_dep_indices,
            captured_locals,
            signal_names,
            store_bindings,
            imports,
            module_decls,
            uses_mount_scope: false,
            is_async: pc.is_async,
            uses_kbp_runtime,
            needs_complex_kbp,
            needs_schemas,
        };
        let fn_sym = if pc.is_fn_expr {
            emit.chunks.push(spec, src.source)
        } else {
            let raw = src
                .source
                .get(pc.span.start as usize..pc.span.end as usize)
                .unwrap_or("");
            emit.chunks.push_with_code(spec, format!("() => ({raw})"))
        };

        body.push(SsrInstr::RegisterComputed {
            target_sig: slot,
            fn_sym,
            deps: dep_slots,
        });

        expr_ctx.signals.insert(
            pc.symbol_id,
            SignalInfo {
                slot,
                val_local,
                ty: lowered.ty,
                symbol_id: pc.symbol_id,
            },
        );
    }

    (
        tracked_signals,
        signal_types,
        all_sig_slots,
        hoisted_const_syms,
    )
}

fn compute_signals_kbp_needs(
    captured_signals: &[u16],
    signal_types: &HashMap<u16, IrType>,
    schemas: &SchemaRegistry<'_>,
) -> (bool, bool) {
    let mut complex = false;
    let mut needs_schemas = false;
    for &sig_idx in captured_signals {
        if let Some(&ty) = signal_types.get(&sig_idx) {
            let (c, s) = classify_kbp_type_needs(ty, schemas);
            complex |= c;
            needs_schemas |= s;
        }
    }
    (complex, needs_schemas)
}

fn extract_mount_trigger(
    src: &ModuleSource<'_>,
    expr: &Expression<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<String> {
    let Expression::ObjectExpression(obj) = unwrap_ts_wrappers(expr) else {
        return None;
    };
    for prop in &obj.properties {
        let ObjectPropertyKind::ObjectProperty(p) = prop else {
            continue;
        };
        if property_key_name(&p.key).as_deref() != Some("trigger") {
            continue;
        }
        match unwrap_ts_wrappers(&p.value) {
            Expression::StringLiteral(s) => match s.value.as_str() {
                Some("visible") => return Some("v".to_owned()),
                Some("idle") => return Some("i".to_owned()),
                Some("interaction") => return Some("e".to_owned()),
                _ => {}
            },
            Expression::ObjectExpression(inner) => {
                for ip in &inner.properties {
                    if let ObjectPropertyKind::ObjectProperty(iprop) = ip
                        && property_key_name(&iprop.key).as_deref() == Some("media")
                        && let Expression::StringLiteral(ms) = unwrap_ts_wrappers(&iprop.value)
                        && let Some(query) = ms.value.as_str()
                        && !query.is_empty()
                    {
                        return Some(format!("m:{query}"));
                    }
                }
            }
            _ => {}
        }
        diagnostics.push(
            FrontendDiagnostic::from_span(
                src,
                p.value.span(),
                "E0303",
                "unrecognized `onMountClient` trigger value",
            )
            .with_help(
                "valid triggers are \"visible\", \"idle\", \"interaction\", or `{ media: \"...\" }`",
            ),
        );
        return None;
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn lower_hooks_and_lazies(
    comp: &DiscoveredComponent<'_>,
    ctx: &LowerGraphCtx<'_>,
    module: &ParsedModule<'_>,
    src: &ModuleSource<'_>,
    decls: &ComponentBodyDecls<'_>,
    tracked_signals: &[TrackedSignal],
    signal_types: &HashMap<u16, IrType>,
    shared_mount_locals: &HashSet<SymbolId>,
    emit: &mut LowerEmitState,
) -> (
    Vec<String>,
    Option<String>,
    HashMap<SymbolId, LazyHandlerInfo>,
) {
    let mut hook_syms: Vec<String> = Vec::with_capacity(decls.pending_hooks.len());
    let mut mount_trigger: Option<String> = None;
    let mut saw_eager_hook = false;

    for hook in &decls.pending_hooks {
        if hook.trigger.is_none() {
            saw_eager_hook = true;
            mount_trigger = None;
        } else if !saw_eager_hook && mount_trigger.is_none() {
            mount_trigger.clone_from(&hook.trigger);
        }
        let is_mount = hook.kind == ClientChunkKind::MountHook;
        let caps = classify_closure_captures(
            &module.semantic,
            hook.span,
            tracked_signals,
            &decls.tracked_locals,
            shared_mount_locals,
            &[],
            is_mount,
        );
        let (signal_names, store_bindings) =
            build_signal_chunk_meta(&caps.captured_signals, tracked_signals);
        let (imports, module_decls) = ctx.collect_chunk_deps(module, src.source, hook.span);
        let uses_kbp_runtime =
            detect_kbp_runtime_usage(src.source, hook.span, &caps.captured_signals);
        let (needs_complex_kbp, needs_schemas) =
            compute_signals_kbp_needs(&caps.captured_signals, signal_types, &ctx.schemas);
        let sym = emit.chunks.push(
            ChunkSpec {
                source_file: &src.display_path,
                component_name: &comp.name,
                kind: hook.kind,
                span: hook.span,
                captured_signals: caps.captured_signals,
                captured_locals: caps.captured_locals,
                signal_names,
                store_bindings,
                imports,
                module_decls,
                uses_mount_scope: caps.uses_mount_scope,
                is_async: hook.is_async,
                uses_kbp_runtime,
                needs_complex_kbp,
                needs_schemas,
            },
            src.source,
        );
        hook_syms.push(sym);
    }

    let mut lazy_handlers: HashMap<SymbolId, LazyHandlerInfo> = HashMap::new();
    for lazy in &decls.pending_lazies {
        let caps = classify_closure_captures(
            &module.semantic,
            lazy.span,
            tracked_signals,
            &decls.tracked_locals,
            shared_mount_locals,
            &[],
            false,
        );
        let (signal_names, store_bindings) =
            build_signal_chunk_meta(&caps.captured_signals, tracked_signals);
        let (imports, module_decls) = ctx.collect_chunk_deps(module, src.source, lazy.span);
        let uses_kbp_runtime =
            detect_kbp_runtime_usage(src.source, lazy.span, &caps.captured_signals);
        let (needs_complex_kbp, needs_schemas) =
            compute_signals_kbp_needs(&caps.captured_signals, signal_types, &ctx.schemas);
        let chunk_sym = emit.chunks.push(
            ChunkSpec {
                source_file: &src.display_path,
                component_name: &comp.name,
                kind: ClientChunkKind::LazyHandler,
                span: lazy.span,
                captured_signals: caps.captured_signals,
                captured_locals: caps.captured_locals,
                signal_names,
                store_bindings,
                imports,
                module_decls,
                uses_mount_scope: caps.uses_mount_scope,
                is_async: lazy.is_async,
                uses_kbp_runtime,
                needs_complex_kbp,
                needs_schemas,
            },
            src.source,
        );
        lazy_handlers.insert(
            lazy.symbol_id,
            LazyHandlerInfo {
                chunk_sym,
                uses_mount_scope: caps.uses_mount_scope,
                span: lazy.span,
            },
        );
    }

    (hook_syms, mount_trigger, lazy_handlers)
}

fn attach_ref_bindings(
    entries: &mut [ClientChunkEntry],
    bound_refs: &[(Option<SymbolId>, ClientRefBinding)],
    semantic: &oxc_semantic::Semantic<'_>,
) {
    if bound_refs.is_empty() {
        return;
    }
    for entry in entries {
        if !matches!(
            entry.kind,
            ClientChunkKind::MountHook
                | ClientChunkKind::EffectHook
                | ClientChunkKind::LazyHandler
                | ClientChunkKind::StructuralBlock
        ) {
            continue;
        }
        let span = Span::new(entry.span_start, entry.span_end);
        for (ref_sym, binding) in bound_refs {
            let referenced = entry
                .captured_locals
                .iter()
                .any(|local| local == &binding.ref_name)
                || ref_sym.is_some_and(|sym| symbol_referenced_in_span(semantic, sym, span));
            if referenced
                && !entry
                    .ref_bindings
                    .iter()
                    .any(|existing| existing.ref_name == binding.ref_name)
            {
                entry.ref_bindings.push(binding.clone());
            }
        }
    }
}

fn bind_component_props_param<'a>(
    comp: &DiscoveredComponent<'a>,
    expr_ctx: &mut ExprLowerCtx<'a, '_>,
    rest_sids: &HashMap<Span, u16>,
    body: &mut Vec<SsrInstr>,
    tracked_locals: &mut Vec<TrackedLocal>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) {
    if let Some(first_param) = comp.fn_ast.params().items.first() {
        match &first_param.pattern {
            BindingPattern::BindingIdentifier(id) => {
                if let Some(sym) = id.symbol_id.get() {
                    expr_ctx.props_symbol = Some(sym);
                    tracked_locals.push(TrackedLocal {
                        symbol_id: sym,
                        name: id.name.as_str().to_owned(),
                        is_mutable: false,
                        is_ref: false,
                    });
                }
            }
            BindingPattern::ObjectPattern(obj) => {
                let has_complex = obj.rest.is_some()
                    || obj
                        .properties
                        .iter()
                        .any(|p| !matches!(p.value, BindingPattern::BindingIdentifier(_)));
                if has_complex {
                    bind_pattern(
                        expr_ctx,
                        &first_param.pattern,
                        IrExpr::Props,
                        comp.props_type,
                        rest_sids,
                        Some(tracked_locals),
                        &mut |dst, ty, expr| {
                            body.push(SsrInstr::Let { dst, ty, expr });
                        },
                        diagnostics,
                    );
                } else if let IrType::Struct(sid) = comp.props_type
                    && let Some(schema) = expr_ctx.ctx.schemas.get_struct(sid)
                {
                    for prop in &obj.properties {
                        let Some(key_name) = property_key_name(&prop.key) else {
                            continue;
                        };
                        if let BindingPattern::BindingIdentifier(bind_id) = &prop.value
                            && let Some(sym) = bind_id.symbol_id.get()
                        {
                            if let Some((f_idx, field)) = schema
                                .fields
                                .iter()
                                .enumerate()
                                .find(|(_, f)| f.name == key_name)
                            {
                                expr_ctx
                                    .destructured_props
                                    .insert(sym, (f_idx as u16, field.ty));
                                tracked_locals.push(TrackedLocal {
                                    symbol_id: sym,
                                    name: bind_id.name.as_str().to_owned(),
                                    is_mutable: false,
                                    is_ref: false,
                                });
                            } else if expr_ctx
                                .ctx
                                .schemas
                                .get_struct_handler_props(sid)
                                .iter()
                                .any(|s| s == &key_name)
                                || parse_event_attr_name(&key_name).is_some()
                            {
                                expr_ctx.destructured_handlers.insert(sym, key_name);
                            } else if expr_ctx
                                .ctx
                                .schemas
                                .get_struct_slot_props(sid)
                                .iter()
                                .any(|s| s == &key_name)
                                || key_name == "children"
                            {
                                let slot_name = if key_name == "children" {
                                    None
                                } else {
                                    Some(key_name)
                                };
                                expr_ctx.destructured_slots.insert(sym, slot_name);
                            }
                        }
                    }
                }
            }
            other => {
                bind_pattern(
                    expr_ctx,
                    other,
                    IrExpr::Props,
                    comp.props_type,
                    rest_sids,
                    Some(tracked_locals),
                    &mut |dst, ty, expr| {
                        body.push(SsrInstr::Let { dst, ty, expr });
                    },
                    diagnostics,
                );
            }
        }
    }
}

fn stmt_always_returns(stmt: &Statement<'_>) -> bool {
    match stmt {
        Statement::ReturnStatement(_) => true,
        Statement::BlockStatement(b) => b.body.iter().any(stmt_always_returns),
        Statement::IfStatement(if_s) => {
            stmt_always_returns(&if_s.consequent)
                && if_s.alternate.as_ref().is_some_and(stmt_always_returns)
        }
        Statement::SwitchStatement(sw) => {
            let mut has_default = false;
            let mut pending_empty = false;
            for case in &sw.cases {
                if case.test.is_none() {
                    has_default = true;
                }
                if case.consequent.is_empty() {
                    pending_empty = true;
                    continue;
                }
                pending_empty = false;
                if !case.consequent.iter().any(stmt_always_returns) {
                    return false;
                }
            }
            has_default && !pending_empty
        }
        _ => false,
    }
}

struct ComponentStmtCtx<'a, 'b, 'c, 'd> {
    jsx_ctx: &'d mut JsxLowerCtx<'a, 'b, 'c>,
    current_scope: ScopeSlotId,
    handled_syms: &'d HashSet<SymbolId>,
    deferred_const_types: &'d HashMap<SymbolId, IrType>,
    client_hook_spans: &'d [Span],
    rest_sids: &'d HashMap<Span, u16>,
}

impl<'a> ComponentStmtCtx<'a, '_, '_, '_> {
    fn lower_stmts(
        &mut self,
        stmts: &'a [Statement<'a>],
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        for (idx, stmt) in stmts.iter().enumerate() {
            match stmt {
                Statement::VariableDeclaration(var_decl) => {
                    for d in &var_decl.declarations {
                        let Some(init) = &d.init else {
                            continue;
                        };
                        let mut expected_ty = None;
                        if let BindingPattern::BindingIdentifier(id) = &d.id
                            && let Some(sym) = id.symbol_id.get()
                        {
                            if self.handled_syms.contains(&sym) {
                                continue;
                            }
                            expected_ty = self.deferred_const_types.get(&sym).copied();
                            if matches!(
                                var_decl.kind,
                                VariableDeclarationKind::Let | VariableDeclarationKind::Var
                            ) {
                                let semantic = &self.jsx_ctx.expr_ctx.module.semantic;
                                let used_in_hook = self
                                    .client_hook_spans
                                    .iter()
                                    .any(|&span| symbol_referenced_in_span(semantic, sym, span));
                                let used_outside_hook = semantic.symbol_references(sym).any(|r| {
                                    let rspan = semantic.reference_span(r);
                                    !self
                                        .client_hook_spans
                                        .iter()
                                        .any(|&h| rspan.start >= h.start && rspan.end <= h.end)
                                });
                                if used_in_hook && !used_outside_hook {
                                    continue;
                                }
                            }
                        }
                        if classify_kelva_call(self.jsx_ctx.expr_ctx.module, init).is_some() {
                            continue;
                        }
                        if let Some(val) = self.jsx_ctx.expr_ctx.lower_expr_with_expected(
                            init,
                            expected_ty,
                            diagnostics,
                        ) {
                            bind_pattern(
                                self.jsx_ctx.expr_ctx,
                                &d.id,
                                val.expr,
                                val.ty,
                                self.rest_sids,
                                None,
                                &mut |dst, ty, expr| {
                                    out.push(SsrInstr::Let { dst, ty, expr });
                                },
                                diagnostics,
                            );
                        }
                    }
                }
                Statement::ExpressionStatement(es) => {
                    if classify_kelva_call(self.jsx_ctx.expr_ctx.module, &es.expression).is_some() {
                        continue;
                    }
                    if let Some((dst, expr)) =
                        lower_assign_or_update(&es.expression, self.jsx_ctx.expr_ctx, diagnostics)
                    {
                        out.push(SsrInstr::Assign { dst, expr });
                    }
                }
                Statement::ReturnStatement(ret) => {
                    if let Some(arg) = &ret.argument
                        && !is_nullish_literal(unwrap_ts_wrappers(arg))
                    {
                        self.jsx_ctx
                            .lower_return_expr(arg, self.current_scope, out, diagnostics);
                    }
                    return;
                }
                Statement::BlockStatement(b) => {
                    self.lower_stmts(&b.body, out, diagnostics);
                }
                Statement::IfStatement(if_s) => {
                    let Some(cond) = self.jsx_ctx.expr_ctx.lower_expr(&if_s.test, diagnostics)
                    else {
                        continue;
                    };
                    let cond_expr = expr_to_bool(cond.expr, cond.ty);
                    let then_returns = stmt_always_returns(&if_s.consequent);
                    let else_returns = if_s.alternate.as_ref().is_some_and(stmt_always_returns);
                    let rest = &stmts[idx + 1..];

                    let mut then_body = Vec::new();
                    self.lower_stmts(stmt_as_slice(&if_s.consequent), &mut then_body, diagnostics);

                    let mut else_body = Vec::new();
                    if let Some(alt) = &if_s.alternate {
                        self.lower_stmts(stmt_as_slice(alt), &mut else_body, diagnostics);
                    }

                    if (then_returns || else_returns) && !rest.is_empty() {
                        if !then_returns {
                            self.lower_stmts(rest, &mut then_body, diagnostics);
                        }
                        if !else_returns {
                            self.lower_stmts(rest, &mut else_body, diagnostics);
                        }
                        out.push(SsrInstr::If {
                            cond: cond_expr,
                            then_body,
                            else_body,
                        });
                        return;
                    }

                    out.push(SsrInstr::If {
                        cond: cond_expr,
                        then_body,
                        else_body,
                    });
                    if then_returns && else_returns {
                        return;
                    }
                }
                Statement::SwitchStatement(sw) => {
                    let rest = &stmts[idx + 1..];
                    let any_case_returns = sw
                        .cases
                        .iter()
                        .any(|c| c.consequent.iter().any(stmt_always_returns));
                    let fold_rest = any_case_returns && !rest.is_empty();
                    lower_switch_to_ifs(
                        self,
                        sw,
                        diagnostics,
                        out,
                        |s| s.jsx_ctx.expr_ctx,
                        |dst, ty, expr| SsrInstr::Let { dst, ty, expr },
                        |cond, then_body, else_body| SsrInstr::If {
                            cond,
                            then_body,
                            else_body,
                        },
                        |s, case_stmts, diags| {
                            let mut case_out = Vec::new();
                            s.lower_stmts(case_stmts, &mut case_out, diags);
                            if fold_rest && !case_stmts.iter().any(stmt_always_returns) {
                                s.lower_stmts(rest, &mut case_out, diags);
                            }
                            case_out
                        },
                        |s, diags| {
                            let mut fallback = Vec::new();
                            if fold_rest {
                                s.lower_stmts(rest, &mut fallback, diags);
                            }
                            fallback
                        },
                    );
                    if fold_rest || stmt_always_returns(stmt) {
                        return;
                    }
                }
                _ => {}
            }
        }
    }
}

fn lower_computed_body<'a>(
    ctx: &mut ExprLowerCtx<'a, '_>,
    fn_expr: &'a Expression<'a>,
    body: &mut Vec<SsrInstr>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<LoweredExpr> {
    match unwrap_parens(fn_expr) {
        Expression::ArrowFunctionExpression(arrow) => match &arrow.body {
            ArrowFunctionBody::FunctionBody(fb) => {
                lower_computed_block_stmts(ctx, &fb.statements, body, diagnostics)
            }
            _ => arrow
                .body
                .as_expression()
                .and_then(|e| ctx.lower_expr(e, diagnostics)),
        },
        Expression::FunctionExpression(func) => func
            .body
            .as_ref()
            .and_then(|fb| lower_computed_block_stmts(ctx, &fb.statements, body, diagnostics)),
        _ => ctx.lower_expr(fn_expr, diagnostics),
    }
}

fn lower_computed_block_stmts<'a>(
    ctx: &mut ExprLowerCtx<'a, '_>,
    stmts: &'a [Statement<'a>],
    body: &mut Vec<SsrInstr>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<LoweredExpr> {
    if !verify_pure_body_statements(ctx.src, stmts, diagnostics) {
        return None;
    }
    let mut scoped_syms: Vec<SymbolId> = Vec::new();
    let result = lower_computed_stmts_inner(ctx, stmts, body, &mut scoped_syms, false, diagnostics);
    for sym in scoped_syms {
        ctx.local_symbols.remove(&sym);
    }
    result
}

fn lower_computed_stmts_inner<'a>(
    ctx: &mut ExprLowerCtx<'a, '_>,
    stmts: &'a [Statement<'a>],
    body: &mut Vec<SsrInstr>,
    scoped_syms: &mut Vec<SymbolId>,
    in_conditional: bool,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Option<LoweredExpr> {
    for (idx, stmt) in stmts.iter().enumerate() {
        match stmt {
            Statement::VariableDeclaration(var_decl) => {
                if in_conditional {
                    diagnostics.push(
                        FrontendDiagnostic::from_span(
                            ctx.src,
                            var_decl.span,
                            "E0303",
                            "variable declarations inside conditional branches of `computed()` are not supported",
                        )
                        .with_help("extract conditional logic into a `@pure` helper function"),
                    );
                    return None;
                }
                for d in &var_decl.declarations {
                    let BindingPattern::BindingIdentifier(id) = &d.id else {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            ctx.src,
                            d.span,
                            "E0303",
                            "destructuring declarations are not supported inside `computed()`",
                        ));
                        continue;
                    };
                    let Some(init) = &d.init else {
                        continue;
                    };
                    if let Some(val) = ctx.lower_expr(init, diagnostics) {
                        let dst = ctx.alloc_local(val.ty);
                        if let Some(sym) = id.symbol_id.get() {
                            ctx.local_symbols.insert(sym, (dst, val.ty));
                            scoped_syms.push(sym);
                        }
                        body.push(SsrInstr::Let {
                            dst,
                            ty: val.ty,
                            expr: val.expr,
                        });
                    }
                }
            }
            Statement::BlockStatement(block) => {
                if let Some(ret) = lower_computed_stmts_inner(
                    ctx,
                    &block.body,
                    body,
                    scoped_syms,
                    in_conditional,
                    diagnostics,
                ) {
                    return Some(ret);
                }
            }
            Statement::ReturnStatement(ret) => {
                if let Some(arg) = &ret.argument {
                    return ctx.lower_expr(arg, diagnostics);
                }
                return None;
            }
            Statement::IfStatement(if_s) => {
                let cond = ctx.lower_expr(&if_s.test, diagnostics)?;
                let cond_expr = expr_to_bool(cond.expr, cond.ty);
                let diags_before = diagnostics.len();
                let then_val = lower_computed_stmts_inner(
                    ctx,
                    stmt_as_slice(&if_s.consequent),
                    body,
                    scoped_syms,
                    true,
                    diagnostics,
                );
                let else_slice = if_s
                    .alternate
                    .as_ref()
                    .map_or(&stmts[idx + 1..], stmt_as_slice);
                let else_val = lower_computed_stmts_inner(
                    ctx,
                    else_slice,
                    body,
                    scoped_syms,
                    true,
                    diagnostics,
                );
                if let (Some(tv), Some(ev)) = (then_val, else_val) {
                    let mut reactive = cond.reactive_signals;
                    reactive.extend(tv.reactive_signals);
                    reactive.extend(ev.reactive_signals);
                    let (then_expr, else_expr, ty) =
                        ctx.unify_branch_types(tv.expr, tv.ty, ev.expr, ev.ty);
                    return Some(LoweredExpr::with_reactive(
                        IrExpr::Ternary {
                            cond: Box::new(cond_expr),
                            then_expr: Box::new(then_expr),
                            else_expr: Box::new(else_expr),
                            ty,
                        },
                        ty,
                        reactive,
                    ));
                }
                if diagnostics.len() == diags_before {
                    diagnostics.push(
                        FrontendDiagnostic::from_span(
                            ctx.src,
                            if_s.span,
                            "E0303",
                            "conditional `if` inside `computed()` must return a value on all branches",
                        )
                        .with_help("add an explicit `else` or trailing `return`"),
                    );
                }
                return None;
            }
            Statement::EmptyStatement(_)
            | Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_) => {}
            other => {
                diagnostics.push(
                    FrontendDiagnostic::from_span(
                        ctx.src,
                        other.span(),
                        "E0303",
                        "statement is not supported inside `computed()`",
                    )
                    .with_help("extract complex logic into a `@pure` helper function"),
                );
                return None;
            }
        }
    }
    None
}

pub(super) enum KelvaCallKind<'a> {
    Signal(&'a oxc_ast::ast::CallExpression<'a>),
    Store(&'a oxc_ast::ast::CallExpression<'a>),
    Computed(&'a oxc_ast::ast::CallExpression<'a>),
    Ref,
    Mount(&'a oxc_ast::ast::CallExpression<'a>),
    Effect(&'a oxc_ast::ast::CallExpression<'a>),
    Lazy(&'a oxc_ast::ast::CallExpression<'a>),
}

pub(super) fn classify_kelva_call<'a>(
    module: &ParsedModule<'a>,
    expr: &'a Expression<'a>,
) -> Option<KelvaCallKind<'a>> {
    let Expression::CallExpression(call) = unwrap_parens(expr) else {
        return None;
    };
    let Expression::Identifier(id) = unwrap_parens(&call.callee) else {
        return None;
    };
    match module.kelva_symbol(id.name.as_str())? {
        "signal" => Some(KelvaCallKind::Signal(call)),
        "store" => Some(KelvaCallKind::Store(call)),
        "computed" => Some(KelvaCallKind::Computed(call)),
        "ref" => Some(KelvaCallKind::Ref),
        "onMountClient" => Some(KelvaCallKind::Mount(call)),
        "effectClient" => Some(KelvaCallKind::Effect(call)),
        "lazy$" => Some(KelvaCallKind::Lazy(call)),
        _ => None,
    }
}

pub(super) fn resolve_simple_signal_type(
    module: &ParsedModule<'_>,
    ts_ty: &TSType<'_>,
) -> Option<IrType> {
    match ts_ty {
        TSType::TSBooleanKeyword(_) => Some(IrType::Bool),
        TSType::TSNumberKeyword(_) => Some(IrType::F64),
        TSType::TSBigIntKeyword(_) => Some(IrType::I64),
        TSType::TSStringKeyword(_) => Some(IrType::Utf8Str),
        TSType::TSParenthesizedType(p) => resolve_simple_signal_type(module, &p.type_annotation),
        TSType::TSTypeReference(tr) => {
            let name = type_name_ident(&tr.type_name)?;
            match module.kelva_symbol(name).unwrap_or(name) {
                "i32" => Some(IrType::I32),
                "i64" => Some(IrType::I64),
                "f64" => Some(IrType::F64),
                "Date" => Some(IrType::Timestamp),
                "Uint8Array" => Some(IrType::Bytes),
                "TrustedHtml" => Some(IrType::TrustedHtml),
                _ => None,
            }
        }
        _ => None,
    }
}

fn collect_inline_event_spans(expr: &Expression<'_>, out: &mut Vec<Span>) {
    match unwrap_parens(expr) {
        Expression::JSXElement(el) => collect_jsx_element_event_spans(el, out),
        Expression::JSXFragment(frag) => {
            for child in &frag.children {
                collect_jsx_child_event_spans(child, out);
            }
        }
        Expression::ConditionalExpression(c) => {
            collect_inline_event_spans(&c.consequent, out);
            collect_inline_event_spans(&c.alternate, out);
        }
        Expression::LogicalExpression(l) => {
            collect_inline_event_spans(&l.left, out);
            collect_inline_event_spans(&l.right, out);
        }
        Expression::CallExpression(call) => {
            for arg in &call.arguments {
                if let Some(e) = arg.as_expression() {
                    collect_inline_event_spans(e, out);
                }
            }
        }
        Expression::ArrowFunctionExpression(arrow) => match &arrow.body {
            ArrowFunctionBody::FunctionBody(body) => collect_body_event_spans(body, out),
            _ => {
                if let Some(e) = arrow.body.as_expression() {
                    collect_inline_event_spans(e, out);
                }
            }
        },
        Expression::FunctionExpression(func) => {
            if let Some(body) = &func.body {
                collect_body_event_spans(body, out);
            }
        }
        _ => {}
    }
}

fn collect_stmt_event_spans(stmts: &[Statement<'_>], out: &mut Vec<Span>) {
    for stmt in stmts {
        match stmt {
            Statement::ExpressionStatement(es) => collect_inline_event_spans(&es.expression, out),
            Statement::ReturnStatement(ret) => {
                if let Some(arg) = &ret.argument {
                    collect_inline_event_spans(arg, out);
                }
            }
            Statement::IfStatement(if_s) => {
                collect_stmt_event_spans(stmt_as_slice(&if_s.consequent), out);
                if let Some(alt) = &if_s.alternate {
                    collect_stmt_event_spans(stmt_as_slice(alt), out);
                }
            }
            Statement::SwitchStatement(sw) => {
                for case in &sw.cases {
                    collect_stmt_event_spans(&case.consequent, out);
                }
            }
            Statement::BlockStatement(b) => {
                collect_stmt_event_spans(&b.body, out);
            }
            _ => {}
        }
    }
}

fn collect_body_event_spans(body: &FunctionBody<'_>, out: &mut Vec<Span>) {
    collect_stmt_event_spans(&body.statements, out);
}

fn collect_jsx_element_event_spans(el: &JSXElement<'_>, out: &mut Vec<Span>) {
    for attr in &el.opening_element.attributes {
        let JSXAttributeItem::Attribute(a) = attr else {
            continue;
        };
        let name = jsx_attr_name(&a.name);
        if parse_event_attr_name(&name).is_some()
            && let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
            && let Some(e) = ec.expression.as_expression()
        {
            match unwrap_parens(e) {
                Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => {
                    out.push(e.span());
                }
                Expression::CallExpression(call) => {
                    if let Some(arg) = call.arguments.first().and_then(Argument::as_expression) {
                        out.push(arg.span());
                    }
                }
                _ => {}
            }
        }
    }
    for child in &el.children {
        collect_jsx_child_event_spans(child, out);
    }
}

fn collect_jsx_child_event_spans(child: &JSXChild<'_>, out: &mut Vec<Span>) {
    match child {
        JSXChild::Element(el) => collect_jsx_element_event_spans(el, out),
        JSXChild::Fragment(frag) => {
            for c in &frag.children {
                collect_jsx_child_event_spans(c, out);
            }
        }
        JSXChild::ExpressionContainer(ec) => {
            if let Some(e) = ec.expression.as_expression() {
                collect_inline_event_spans(e, out);
            }
        }
        JSXChild::Text(_) | JSXChild::Spread(_) => {}
    }
}
