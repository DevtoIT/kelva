use std::collections::{BTreeSet, HashMap, HashSet};

use oxc_ast::ast::{
    ArrayExpressionElement, BinaryOperator, ChainElement, Expression, LogicalOperator,
    ObjectPropertyKind, TSLiteral, TSType, TSTypeOperatorOperator, UnaryOperator,
};
use oxc_semantic::SymbolId;
use oxc_span::GetSpan;

use kelvac_ir::{BinOpKind, BuiltinOp, IrExpr, IrType, LocalId, PureFnId, UnaryOpKind};

use crate::diag::FrontendDiagnostic;
use crate::graph::{ModuleId, ModuleSource, ParsedModule, resolve_symbol};
use crate::schema::property_key_name;

use super::component::resolve_simple_signal_type;
use super::{
    DiscoveredComponent, LowerGraphCtx, LoweredExpr, PureFnEntry, SignalInfo, align_numeric_pair,
    coerce_expr_to_type, is_nullish_literal, is_type_assignable, is_zero_literal, promote_to_f64,
    unwrap_parens, unwrap_ts_wrappers,
};

pub(super) struct ExprLowerCtx<'a, 'b> {
    pub(super) ctx: &'b LowerGraphCtx<'a>,
    pub(super) module: &'a ParsedModule<'a>,
    pub(super) src: &'a ModuleSource<'a>,
    pub(super) props_type: IrType,
    pub(super) props_symbol: Option<SymbolId>,
    pub(super) destructured_props: HashMap<SymbolId, (u16, IrType)>,
    pub(super) destructured_slots: HashMap<SymbolId, Option<String>>,
    pub(super) destructured_handlers: HashMap<SymbolId, String>,
    pub(super) signals: HashMap<SymbolId, SignalInfo>,
    pub(super) stores: HashMap<SymbolId, HashMap<String, SignalInfo>>,
    pub(super) local_symbols: HashMap<SymbolId, (LocalId, IrType)>,
    pub(super) locals: Vec<(LocalId, IrType)>,
    next_local: u32,
    resolving_consts: HashSet<(ModuleId, String)>,
}

impl<'a, 'b> ExprLowerCtx<'a, 'b> {
    pub(super) fn new_pure(ctx: &'b LowerGraphCtx<'a>, entry: &PureFnEntry<'a>) -> Self {
        let mut local_symbols = HashMap::new();
        for &(sym, id, ty) in &entry.param_symbols {
            local_symbols.insert(sym, (id, ty));
        }
        Self {
            ctx,
            module: &ctx.parsed[entry.module_id.0],
            src: &ctx.graph.modules[entry.module_id.0],
            props_type: IrType::Bool,
            props_symbol: None,
            destructured_props: HashMap::new(),
            destructured_slots: HashMap::new(),
            destructured_handlers: HashMap::new(),
            signals: HashMap::new(),
            stores: HashMap::new(),
            local_symbols,
            locals: Vec::new(),
            next_local: entry.params.len() as u32,
            resolving_consts: HashSet::new(),
        }
    }

    pub(super) fn new_component(
        ctx: &'b LowerGraphCtx<'a>,
        comp: &DiscoveredComponent<'a>,
    ) -> Self {
        Self {
            ctx,
            module: &ctx.parsed[comp.module_id.0],
            src: &ctx.graph.modules[comp.module_id.0],
            props_type: comp.props_type,
            props_symbol: None,
            destructured_props: HashMap::new(),
            destructured_slots: HashMap::new(),
            destructured_handlers: HashMap::new(),
            signals: HashMap::new(),
            stores: HashMap::new(),
            local_symbols: HashMap::new(),
            locals: Vec::new(),
            next_local: 0,
            resolving_consts: HashSet::new(),
        }
    }

    fn new_const(
        ctx: &'b LowerGraphCtx<'a>,
        module_id: ModuleId,
        resolving_consts: HashSet<(ModuleId, String)>,
    ) -> Self {
        Self {
            ctx,
            module: &ctx.parsed[module_id.0],
            src: &ctx.graph.modules[module_id.0],
            props_type: IrType::Bool,
            props_symbol: None,
            destructured_props: HashMap::new(),
            destructured_slots: HashMap::new(),
            destructured_handlers: HashMap::new(),
            signals: HashMap::new(),
            stores: HashMap::new(),
            local_symbols: HashMap::new(),
            locals: Vec::new(),
            next_local: 0,
            resolving_consts,
        }
    }

    pub(super) fn is_store_expr(&self, expr: &Expression<'_>) -> bool {
        if let Expression::Identifier(id) = unwrap_ts_wrappers(expr)
            && let Some(sym) = self.resolve_ident_symbol(id)
        {
            return self.stores.contains_key(&sym);
        }
        false
    }

    pub(super) fn alloc_local(&mut self, ty: IrType) -> LocalId {
        let id = LocalId(self.next_local);
        self.next_local += 1;
        self.locals.push((id, ty));
        id
    }

    pub(super) fn resolve_ident_symbol(
        &self,
        id: &oxc_ast::ast::IdentifierReference<'_>,
    ) -> Option<SymbolId> {
        let ref_id = id.reference_id.get()?;
        self.module
            .semantic
            .scoping()
            .get_reference(ref_id)
            .symbol_id()
    }

    fn lookup_pure_fn(&self, name: &str) -> Option<PureFnId> {
        resolve_symbol(
            self.ctx.parsed,
            self.module.id,
            name,
            |mod_id, sym| self.ctx.pure_index.get(&(mod_id, sym.to_owned())).copied(),
            |_| None,
        )
    }

    fn lookup_module_const(
        &self,
        name: &str,
    ) -> Option<(ModuleId, String, &'a Expression<'a>, Option<IrType>)> {
        resolve_symbol(
            self.ctx.parsed,
            self.module.id,
            name,
            |mod_id, sym| {
                self.ctx
                    .module_consts
                    .get(&(mod_id, sym.to_owned()))
                    .map(|e| (mod_id, sym.to_owned(), e.init, e.explicit_ty))
            },
            |_| None,
        )
    }

    fn option_of(&self, ty: IrType) -> IrType {
        if matches!(ty, IrType::Option(_)) {
            ty
        } else {
            IrType::Option(self.ctx.schemas.intern_type(ty))
        }
    }

    pub(super) fn lower_expr(
        &mut self,
        expr: &Expression<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        self.lower_expr_with_expected(expr, None, diagnostics)
    }

    pub(super) fn lower_expr_with_expected(
        &mut self,
        expr: &Expression<'_>,
        expected: Option<IrType>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        match expr {
            Expression::ParenthesizedExpression(p) => {
                self.lower_expr_with_expected(&p.expression, expected, diagnostics)
            }
            Expression::NullLiteral(_) => {
                let ty = match expected {
                    Some(t @ IrType::Option(_)) => t,
                    Some(t) => self.option_of(t),
                    None => self.option_of(IrType::Bool),
                };
                Some(LoweredExpr::plain(IrExpr::ConstNull, ty))
            }
            Expression::BooleanLiteral(lit) => Some(LoweredExpr::plain(
                IrExpr::ConstBool(lit.value),
                IrType::Bool,
            )),
            Expression::NumericLiteral(lit) => {
                Some(LoweredExpr::plain(IrExpr::ConstF64(lit.value), IrType::F64))
            }
            Expression::BigIntLiteral(lit) => {
                let raw = lit.value.as_str().trim_end_matches('n').replace('_', "");
                let parsed = if let Some(hex) =
                    raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X"))
                {
                    i64::from_str_radix(hex, 16)
                } else if let Some(oct) = raw.strip_prefix("0o").or_else(|| raw.strip_prefix("0O"))
                {
                    i64::from_str_radix(oct, 8)
                } else if let Some(bin) = raw.strip_prefix("0b").or_else(|| raw.strip_prefix("0B"))
                {
                    i64::from_str_radix(bin, 2)
                } else {
                    raw.parse::<i64>()
                };
                if let Ok(parsed_val) = parsed {
                    Some(LoweredExpr::plain(
                        IrExpr::ConstI64(parsed_val),
                        IrType::I64,
                    ))
                } else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        lit.span,
                        "E0303",
                        format!(
                            "BigInt literal `{}` exceeds signed 64-bit integer range",
                            lit.value
                        ),
                    ));
                    None
                }
            }
            Expression::StringLiteral(lit) => Some(LoweredExpr::plain(
                IrExpr::ConstStr(lit.value.as_str().unwrap_or("").to_owned()),
                IrType::Utf8Str,
            )),
            Expression::TemplateLiteral(tpl) => {
                let mut parts = Vec::new();
                let mut reactive_signals = BTreeSet::new();
                let mut last_is_str = true;
                for (i, quasi) in tpl.quasis.iter().enumerate() {
                    let text = match quasi.value.cooked {
                        Some(c) => c.as_str().unwrap_or(quasi.value.raw.as_str()),
                        None => quasi.value.raw.as_str(),
                    };
                    if !text.is_empty() {
                        parts.push(IrExpr::ConstStr(text.to_owned()));
                        last_is_str = true;
                    }
                    if let Some(e) = tpl.expressions.get(i) {
                        let lowered = self.lower_expr(e, diagnostics)?;
                        reactive_signals.extend(lowered.reactive_signals);
                        last_is_str = lowered.ty == IrType::Utf8Str;
                        parts.push(lowered.expr);
                    }
                }
                let result_expr = if parts.is_empty() {
                    IrExpr::ConstStr(String::new())
                } else if parts.len() == 1 && last_is_str {
                    parts.pop().unwrap_or(IrExpr::ConstStr(String::new()))
                } else if parts.len() == 1 {
                    IrExpr::CallBuiltin {
                        op: BuiltinOp::ToString,
                        args: parts,
                        ret_ty: IrType::Utf8Str,
                    }
                } else {
                    IrExpr::StrConcat(parts)
                };
                Some(LoweredExpr::with_reactive(
                    result_expr,
                    IrType::Utf8Str,
                    reactive_signals,
                ))
            }
            Expression::Identifier(id) => {
                if id.name.as_str() == "undefined" {
                    let ty = match expected {
                        Some(t @ IrType::Option(_)) => t,
                        Some(t) => self.option_of(t),
                        None => self.option_of(IrType::Bool),
                    };
                    return Some(LoweredExpr::plain(IrExpr::ConstNull, ty));
                }
                if let Some(sym) = self.resolve_ident_symbol(id) {
                    if self.props_symbol == Some(sym) {
                        return Some(LoweredExpr::plain(IrExpr::Props, self.props_type));
                    }
                    if let Some(&(field_idx, ty)) = self.destructured_props.get(&sym) {
                        return Some(LoweredExpr::plain(
                            IrExpr::Field {
                                base: Box::new(IrExpr::Props),
                                field_idx,
                                ty,
                            },
                            ty,
                        ));
                    }
                    if let Some(sig) = self.signals.get(&sym) {
                        let mut reactive = BTreeSet::new();
                        reactive.insert(sig.slot);
                        return Some(LoweredExpr {
                            expr: IrExpr::Local(sig.val_local),
                            ty: sig.ty,
                            signal: Some(sig.slot),
                            reactive_signals: reactive,
                            is_live_signal_value: true,
                        });
                    }
                    if let Some(&(local_id, ty)) = self.local_symbols.get(&sym) {
                        return Some(LoweredExpr::plain(IrExpr::Local(local_id), ty));
                    }
                }
                if let Some((const_mod, const_name, const_init, const_ty)) =
                    self.lookup_module_const(id.name.as_str())
                {
                    let key = (const_mod, const_name);
                    if self.resolving_consts.insert(key.clone()) {
                        let mut const_ctx = ExprLowerCtx::new_const(
                            self.ctx,
                            const_mod,
                            std::mem::take(&mut self.resolving_consts),
                        );
                        let lowered = const_ctx.lower_expr_with_expected(
                            const_init,
                            const_ty.or(expected),
                            diagnostics,
                        );
                        self.resolving_consts = const_ctx.resolving_consts;
                        self.resolving_consts.remove(&key);
                        return lowered;
                    }
                }
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    id.span,
                    "E0303",
                    format!(
                        "identifier `{}` cannot be resolved in synchronous view or `@pure` expression",
                        id.name
                    ),
                ));
                None
            }
            Expression::ArrayExpression(arr) => {
                let expected_elem = match expected {
                    Some(IrType::List(tid)) => self.ctx.schemas.resolve_type_id(tid),
                    Some(IrType::Option(oid)) => match self.ctx.schemas.resolve_type_id(oid) {
                        Some(IrType::List(tid)) => self.ctx.schemas.resolve_type_id(tid),
                        _ => None,
                    },
                    _ => None,
                };
                let mut lowered_items = Vec::with_capacity(arr.elements.len());
                let mut reactive_signals = BTreeSet::new();
                for elem in &arr.elements {
                    let Some(e) = elem.as_expression() else {
                        if matches!(elem, ArrayExpressionElement::SpreadElement(_)) {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                elem.span(),
                                "E0303",
                                "spread elements in array literals are not supported in view expressions",
                            ));
                            return None;
                        }
                        continue;
                    };
                    let lowered = self.lower_expr_with_expected(e, expected_elem, diagnostics)?;
                    reactive_signals.extend(lowered.reactive_signals);
                    lowered_items.push((lowered.expr, lowered.ty, e.span()));
                }
                let elem_ty = if let Some(exp) = expected_elem {
                    for (expr, ty, span) in &lowered_items {
                        if matches!(expr, IrExpr::ConstNull) {
                            if !matches!(exp, IrType::Option(_)) {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    *span,
                                    "E0303",
                                    format!(
                                        "array element is not nullable (expected `{}`)",
                                        self.ctx.schemas.display_type(exp),
                                    ),
                                ));
                                return None;
                            }
                            continue;
                        }
                        let compatible = if let IrType::Option(inner_id) = exp
                            && !matches!(ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            is_type_assignable(*ty, inner_ty)
                        } else {
                            is_type_assignable(*ty, exp)
                        };
                        if !compatible {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                *span,
                                "E0303",
                                format!(
                                    "incompatible array element type: expected `{}`, got `{}`",
                                    self.ctx.schemas.display_type(exp),
                                    self.ctx.schemas.display_type(*ty),
                                ),
                            ));
                            return None;
                        }
                    }
                    exp
                } else {
                    let mut unified: Option<IrType> = None;
                    let mut saw_null = false;
                    for (expr, ty, span) in &lowered_items {
                        if matches!(expr, IrExpr::ConstNull) {
                            saw_null = true;
                            continue;
                        }
                        if let Some(cur) = unified {
                            if cur == *ty {
                                continue;
                            }
                            if cur.is_numeric() && ty.is_numeric() {
                                unified = Some(if cur == IrType::F64 || *ty == IrType::F64 {
                                    IrType::F64
                                } else if cur == IrType::I64 || *ty == IrType::I64 {
                                    IrType::I64
                                } else {
                                    IrType::I32
                                });
                            } else if let IrType::Option(cid) = cur
                                && !matches!(ty, IrType::Option(_))
                                && let Some(inner) = self.ctx.schemas.resolve_type_id(cid)
                                && is_type_assignable(*ty, inner)
                            {
                                if inner.is_numeric() && ty.is_numeric() {
                                    let widened = if inner == IrType::F64 || *ty == IrType::F64 {
                                        IrType::F64
                                    } else if inner == IrType::I64 || *ty == IrType::I64 {
                                        IrType::I64
                                    } else {
                                        IrType::I32
                                    };
                                    unified = Some(self.option_of(widened));
                                }
                            } else if let IrType::Option(tid) = *ty
                                && !matches!(cur, IrType::Option(_))
                                && let Some(inner) = self.ctx.schemas.resolve_type_id(tid)
                                && is_type_assignable(cur, inner)
                            {
                                if inner.is_numeric() && cur.is_numeric() {
                                    let widened = if inner == IrType::F64 || cur == IrType::F64 {
                                        IrType::F64
                                    } else if inner == IrType::I64 || cur == IrType::I64 {
                                        IrType::I64
                                    } else {
                                        IrType::I32
                                    };
                                    unified = Some(self.option_of(widened));
                                } else {
                                    unified = Some(*ty);
                                }
                            } else {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    *span,
                                    "E0303",
                                    format!(
                                        "incompatible array element type: expected `{}`, got `{}`",
                                        self.ctx.schemas.display_type(cur),
                                        self.ctx.schemas.display_type(*ty),
                                    ),
                                ));
                                return None;
                            }
                        } else {
                            unified = Some(*ty);
                        }
                    }
                    match unified {
                        Some(t) if saw_null => self.option_of(t),
                        Some(t) => t,
                        None if saw_null => self.option_of(IrType::Bool),
                        None => IrType::Utf8Str,
                    }
                };
                let items = lowered_items
                    .into_iter()
                    .map(|(expr, ty, _)| {
                        if matches!(expr, IrExpr::ConstNull) {
                            return expr;
                        }
                        let target_ty = if let IrType::Option(inner_id) = elem_ty
                            && !matches!(ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            inner_ty
                        } else {
                            elem_ty
                        };
                        coerce_expr_to_type(expr, ty, target_ty)
                    })
                    .collect();
                let elem_id = self.ctx.schemas.intern_type(elem_ty);
                Some(LoweredExpr::with_reactive(
                    IrExpr::ListLit {
                        items,
                        ty: IrType::List(elem_id),
                    },
                    IrType::List(elem_id),
                    reactive_signals,
                ))
            }
            Expression::ObjectExpression(obj) => {
                let target_sid = match expected {
                    Some(IrType::Struct(sid)) => Some(sid),
                    Some(IrType::Option(oid)) => match self.ctx.schemas.resolve_type_id(oid) {
                        Some(IrType::Struct(sid)) => Some(sid),
                        _ => None,
                    },
                    _ => None,
                };
                let Some(sid) = target_sid else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        obj.span,
                        "E0303",
                        "untyped object literal in view expression requires a known struct type",
                    ));
                    return None;
                };
                let schema = self.ctx.schemas.get_struct(sid)?;
                let schema_name = schema.name.clone();
                let fields_spec: Vec<(String, IrType)> = schema
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty))
                    .collect();
                let mut provided: HashMap<String, Option<LoweredExpr>> = HashMap::new();
                let mut reactive_signals = BTreeSet::new();
                for prop in &obj.properties {
                    let ObjectPropertyKind::ObjectProperty(p) = prop else {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            prop.span(),
                            "E0303",
                            "spread properties in object literals are not supported in view expressions",
                        ));
                        return None;
                    };
                    let Some(key) = property_key_name(&p.key) else {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            p.span,
                            "E0303",
                            "computed property keys are not supported in object literals",
                        ));
                        return None;
                    };
                    let field_ty = fields_spec.iter().find(|(n, _)| n == &key).map(|(_, t)| *t);
                    let Some(expected_fty) = field_ty else {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            p.span,
                            "E0303",
                            format!("unknown field `{key}` on struct `{schema_name}`"),
                        ));
                        return None;
                    };
                    if is_nullish_literal(unwrap_ts_wrappers(&p.value)) {
                        if !matches!(expected_fty, IrType::Option(_)) {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                p.span,
                                "E0303",
                                format!("field `{key}` is not nullable"),
                            ));
                            return None;
                        }
                        provided.insert(key, None);
                    } else {
                        let lowered = self.lower_expr_with_expected(
                            &p.value,
                            Some(expected_fty),
                            diagnostics,
                        )?;
                        let compatible = if let IrType::Option(inner_id) = expected_fty
                            && !matches!(lowered.ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            is_type_assignable(lowered.ty, inner_ty)
                        } else {
                            is_type_assignable(lowered.ty, expected_fty)
                        };
                        if !compatible {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                p.value.span(),
                                "E0303",
                                format!(
                                    "field `{key}` on struct `{schema_name}` expected `{}`, got `{}`",
                                    self.ctx.schemas.display_type(expected_fty),
                                    self.ctx.schemas.display_type(lowered.ty),
                                ),
                            ));
                            return None;
                        }
                        reactive_signals.extend(lowered.reactive_signals.iter().copied());
                        provided.insert(key, Some(lowered));
                    }
                }
                let mut field_exprs = Vec::with_capacity(fields_spec.len());
                for (fname, fty) in &fields_spec {
                    if let Some(Some(val)) = provided.remove(fname) {
                        let target_ty = if let IrType::Option(inner_id) = *fty
                            && !matches!(val.ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            inner_ty
                        } else {
                            *fty
                        };
                        field_exprs.push(coerce_expr_to_type(val.expr, val.ty, target_ty));
                    } else if matches!(fty, IrType::Option(_)) {
                        field_exprs.push(IrExpr::ConstNull);
                    } else {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            obj.span,
                            "E0303",
                            format!("missing required field `{fname}` in object literal"),
                        ));
                        return None;
                    }
                }
                Some(LoweredExpr::with_reactive(
                    IrExpr::StructLit {
                        schema_id: sid,
                        fields: field_exprs,
                    },
                    IrType::Struct(sid),
                    reactive_signals,
                ))
            }
            Expression::ComputedMemberExpression(mem) => self.lower_computed_member(
                &mem.object,
                &mem.expression,
                mem.optional,
                mem.span,
                diagnostics,
            ),
            Expression::ChainExpression(chain) => {
                self.lower_chain_element(&chain.expression, diagnostics)
            }
            Expression::ConditionalExpression(tern) => {
                let cond = self.lower_expr(&tern.test, diagnostics)?;
                let then_val =
                    self.lower_expr_with_expected(&tern.consequent, expected, diagnostics)?;
                let else_val =
                    self.lower_expr_with_expected(&tern.alternate, expected, diagnostics)?;
                let mut reactive_signals = cond.reactive_signals;
                reactive_signals.extend(then_val.reactive_signals);
                reactive_signals.extend(else_val.reactive_signals);

                let cond_expr = if cond.ty == IrType::Bool {
                    cond.expr
                } else {
                    IrExpr::ToBool(Box::new(cond.expr))
                };
                let (then_expr, else_expr, ty) =
                    self.unify_branch_types(then_val.expr, then_val.ty, else_val.expr, else_val.ty);
                Some(LoweredExpr::with_reactive(
                    IrExpr::Ternary {
                        cond: Box::new(cond_expr),
                        then_expr: Box::new(then_expr),
                        else_expr: Box::new(else_expr),
                        ty,
                    },
                    ty,
                    reactive_signals,
                ))
            }
            Expression::TSAsExpression(ts_as) => {
                if let Some(target_ty) =
                    resolve_simple_signal_type(self.module, &ts_as.type_annotation)
                {
                    if let Expression::NumericLiteral(num) = unwrap_parens(&ts_as.expression) {
                        return match target_ty {
                            IrType::I32 => Some(LoweredExpr::plain(
                                IrExpr::ConstI32(num.value as i32),
                                IrType::I32,
                            )),
                            IrType::I64 => Some(LoweredExpr::plain(
                                IrExpr::ConstI64(num.value as i64),
                                IrType::I64,
                            )),
                            IrType::F64 => {
                                Some(LoweredExpr::plain(IrExpr::ConstF64(num.value), IrType::F64))
                            }
                            _ => Some(LoweredExpr::plain(
                                IrExpr::Cast {
                                    expr: Box::new(IrExpr::ConstF64(num.value)),
                                    target_ty,
                                },
                                target_ty,
                            )),
                        };
                    }
                    let inner = self.lower_expr(&ts_as.expression, diagnostics)?;
                    let expr = if inner.ty == target_ty {
                        inner.expr
                    } else {
                        IrExpr::Cast {
                            expr: Box::new(inner.expr),
                            target_ty,
                        }
                    };
                    return Some(LoweredExpr::with_reactive(
                        expr,
                        target_ty,
                        inner.reactive_signals,
                    ));
                }
                match classify_non_simple_as_target(self.module, &ts_as.type_annotation) {
                    AsTargetKind::Const => {
                        self.lower_expr_with_expected(&ts_as.expression, expected, diagnostics)
                    }
                    AsTargetKind::Compatible { expected, nullable } => {
                        let inner = self.lower_expr(&ts_as.expression, diagnostics)?;
                        let inner_matches = if let IrType::Option(inner_id) = inner.ty
                            && nullable
                        {
                            self.ctx
                                .schemas
                                .resolve_type_id(inner_id)
                                .is_some_and(|t| is_type_assignable(t, expected))
                        } else {
                            is_type_assignable(inner.ty, expected)
                        };
                        if !inner_matches {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                ts_as.span,
                                "E0303",
                                format!(
                                    "incompatible type assertion: cannot assert `{}` as `{}`",
                                    self.ctx.schemas.display_type(inner.ty),
                                    self.ctx.schemas.display_type(expected),
                                ),
                            ));
                            return None;
                        }
                        Some(inner)
                    }
                    AsTargetKind::Unsupported => {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            ts_as.span,
                            "E0303",
                            "unsupported non-primitive `as` type assertion in synchronous view or `@pure` expression",
                        ));
                        None
                    }
                }
            }
            Expression::TSSatisfiesExpression(sat) => {
                self.lower_expr_with_expected(&sat.expression, expected, diagnostics)
            }
            Expression::TSNonNullExpression(nn) => {
                let inner = self.lower_expr(&nn.expression, diagnostics)?;
                let ty = match inner.ty {
                    IrType::Option(tid) => {
                        self.ctx.schemas.resolve_type_id(tid).unwrap_or(inner.ty)
                    }
                    other => other,
                };
                Some(LoweredExpr { ty, ..inner })
            }
            Expression::StaticMemberExpression(member) => {
                let prop_name = member.property.name.as_str();
                if let Expression::Identifier(id) = unwrap_parens(&member.object)
                    && let Some(sym) = self.resolve_ident_symbol(id)
                {
                    if prop_name == "value"
                        && let Some(sig) = self.signals.get(&sym)
                    {
                        let mut reactive = BTreeSet::new();
                        reactive.insert(sig.slot);
                        return Some(LoweredExpr {
                            expr: IrExpr::Local(sig.val_local),
                            ty: sig.ty,
                            signal: Some(sig.slot),
                            reactive_signals: reactive,
                            is_live_signal_value: false,
                        });
                    }
                    if let Some(store_fields) = self.stores.get(&sym) {
                        if let Some(sig) = store_fields.get(prop_name) {
                            let mut reactive = BTreeSet::new();
                            reactive.insert(sig.slot);
                            return Some(LoweredExpr {
                                expr: IrExpr::Local(sig.val_local),
                                ty: sig.ty,
                                signal: Some(sig.slot),
                                reactive_signals: reactive,
                                is_live_signal_value: true,
                            });
                        }
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            member.span,
                            "E0303",
                            format!("unknown field `{prop_name}` on store `{}`", id.name),
                        ));
                        return None;
                    }
                }

                let obj = self.lower_expr(&member.object, diagnostics)?;
                self.lower_static_member_on_obj(
                    obj,
                    prop_name,
                    member.optional,
                    member.span,
                    diagnostics,
                )
            }
            Expression::UnaryExpression(un) => {
                if un.operator == UnaryOperator::Void {
                    let _ = self.lower_expr(&un.argument, diagnostics);
                    return Some(LoweredExpr::plain(
                        IrExpr::ConstNull,
                        self.option_of(IrType::Bool),
                    ));
                }
                let inner = self.lower_expr(&un.argument, diagnostics)?;
                match un.operator {
                    UnaryOperator::LogicalNot => {
                        let expr = if inner.ty == IrType::Bool {
                            IrExpr::UnaryOp {
                                op: UnaryOpKind::Not,
                                expr: Box::new(inner.expr),
                                ty: IrType::Bool,
                            }
                        } else {
                            IrExpr::UnaryOp {
                                op: UnaryOpKind::Not,
                                expr: Box::new(IrExpr::ToBool(Box::new(inner.expr))),
                                ty: IrType::Bool,
                            }
                        };
                        Some(LoweredExpr::with_reactive(
                            expr,
                            IrType::Bool,
                            inner.reactive_signals,
                        ))
                    }
                    UnaryOperator::Typeof => Some(LoweredExpr::with_reactive(
                        IrExpr::TypeOf(Box::new(inner.expr)),
                        IrType::Utf8Str,
                        inner.reactive_signals,
                    )),
                    UnaryOperator::UnaryNegation => Some(LoweredExpr::with_reactive(
                        IrExpr::UnaryOp {
                            op: UnaryOpKind::Neg,
                            expr: Box::new(inner.expr),
                            ty: inner.ty,
                        },
                        inner.ty,
                        inner.reactive_signals,
                    )),
                    UnaryOperator::BitwiseNot => Some(LoweredExpr::with_reactive(
                        IrExpr::UnaryOp {
                            op: UnaryOpKind::BitNot,
                            expr: Box::new(inner.expr),
                            ty: inner.ty,
                        },
                        inner.ty,
                        inner.reactive_signals,
                    )),
                    UnaryOperator::UnaryPlus => Some(LoweredExpr::with_reactive(
                        promote_to_f64(inner.expr, inner.ty),
                        IrType::F64,
                        inner.reactive_signals,
                    )),
                    _ => {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            un.span,
                            "E0303",
                            "unsupported unary operator in view or `@pure` expression",
                        ));
                        None
                    }
                }
            }
            Expression::BinaryExpression(bin) => self.lower_binary_expr(bin, diagnostics),
            Expression::LogicalExpression(log) => {
                let lhs = self.lower_expr_with_expected(&log.left, expected, diagnostics)?;
                let rhs = self.lower_expr_with_expected(&log.right, expected, diagnostics)?;
                let mut reactive_signals = lhs.reactive_signals;
                reactive_signals.extend(rhs.reactive_signals);
                match log.operator {
                    LogicalOperator::And => {
                        let ty = if lhs.ty == IrType::Bool && rhs.ty == IrType::Bool {
                            IrType::Bool
                        } else if matches!(expected, Some(IrType::Option(_))) {
                            self.option_of(rhs.ty)
                        } else {
                            rhs.ty
                        };
                        Some(LoweredExpr::with_reactive(
                            IrExpr::BinOp {
                                op: BinOpKind::And,
                                lhs: Box::new(lhs.expr),
                                rhs: Box::new(rhs.expr),
                                ty,
                            },
                            ty,
                            reactive_signals,
                        ))
                    }
                    LogicalOperator::Or => {
                        let (lhs_e, rhs_e, ty) = if lhs.ty == IrType::Bool && rhs.ty == IrType::Bool
                        {
                            (lhs.expr, rhs.expr, IrType::Bool)
                        } else if let IrType::Option(inner_id) = lhs.ty
                            && !matches!(rhs.ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            let ty = if is_type_assignable(inner_ty, rhs.ty) {
                                rhs.ty
                            } else {
                                inner_ty
                            };
                            (lhs.expr, rhs.expr, ty)
                        } else {
                            self.unify_branch_types(lhs.expr, lhs.ty, rhs.expr, rhs.ty)
                        };
                        Some(LoweredExpr::with_reactive(
                            IrExpr::BinOp {
                                op: BinOpKind::Or,
                                lhs: Box::new(lhs_e),
                                rhs: Box::new(rhs_e),
                                ty,
                            },
                            ty,
                            reactive_signals,
                        ))
                    }
                    LogicalOperator::Coalesce => {
                        let ty = if matches!(lhs.expr, IrExpr::ConstNull) {
                            rhs.ty
                        } else if let IrType::Option(inner_id) = lhs.ty
                            && !matches!(rhs.ty, IrType::Option(_))
                        {
                            self.ctx.schemas.resolve_type_id(inner_id).unwrap_or(rhs.ty)
                        } else {
                            lhs.ty
                        };
                        Some(LoweredExpr::with_reactive(
                            IrExpr::NullishCoalesce {
                                lhs: Box::new(lhs.expr),
                                rhs: Box::new(rhs.expr),
                                ty,
                            },
                            ty,
                            reactive_signals,
                        ))
                    }
                }
            }
            Expression::CallExpression(call) => self.lower_call_expr(call, diagnostics),
            other => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    other.span(),
                    "E0303",
                    "expression is not allowed in synchronous view or `@pure` subset",
                ));
                None
            }
        }
    }

    fn lower_binary_expr(
        &mut self,
        bin: &oxc_ast::ast::BinaryExpression<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        if bin.operator == BinaryOperator::BitwiseOR
            && is_zero_literal(&bin.right)
            && let Expression::BinaryExpression(inner_div) = unwrap_parens(&bin.left)
            && inner_div.operator == BinaryOperator::Division
        {
            return self.lower_truncated_division(inner_div, diagnostics);
        }

        if matches!(
            bin.operator,
            BinaryOperator::Equality
                | BinaryOperator::StrictEquality
                | BinaryOperator::Inequality
                | BinaryOperator::StrictInequality
        ) {
            let non_nullish = if is_nullish_literal(&bin.right) {
                Some(&bin.left)
            } else if is_nullish_literal(&bin.left) {
                Some(&bin.right)
            } else {
                None
            };
            if let Some(other_expr) = non_nullish {
                let is_eq = matches!(
                    bin.operator,
                    BinaryOperator::Equality | BinaryOperator::StrictEquality
                );
                let base = self.lower_expr(other_expr, diagnostics)?;
                let is_some = IrExpr::IsSome(Box::new(base.expr));
                let expr = if is_eq {
                    IrExpr::UnaryOp {
                        op: UnaryOpKind::Not,
                        expr: Box::new(is_some),
                        ty: IrType::Bool,
                    }
                } else {
                    is_some
                };
                return Some(LoweredExpr::with_reactive(
                    expr,
                    IrType::Bool,
                    base.reactive_signals,
                ));
            }
        }

        if bin.operator == BinaryOperator::In {
            if let Expression::StringLiteral(key_lit) = unwrap_parens(&bin.left)
                && let Some(key) = key_lit.value.as_str()
            {
                let rhs = self.lower_expr(&bin.right, diagnostics)?;
                if let IrType::Struct(sid) = rhs.ty
                    && let Some(schema) = self.ctx.schemas.get_struct(sid)
                {
                    let has_field = schema.fields.iter().any(|f| f.name == key);
                    return Some(LoweredExpr::with_reactive(
                        IrExpr::ConstBool(has_field),
                        IrType::Bool,
                        rhs.reactive_signals,
                    ));
                }
            }
            diagnostics.push(FrontendDiagnostic::from_span(
                self.src,
                bin.span,
                "E0303",
                "`in` operator requires a string literal key and struct target in view expressions",
            ));
            return None;
        }

        if bin.operator == BinaryOperator::Instanceof {
            let lhs = self.lower_expr(&bin.left, diagnostics)?;
            if let Expression::Identifier(id) = unwrap_parens(&bin.right) {
                let matched = match id.name.as_str() {
                    "Date" => lhs.ty == IrType::Timestamp,
                    "Array" => matches!(lhs.ty, IrType::List(_) | IrType::Tuple(_)),
                    "Map" => matches!(lhs.ty, IrType::Map(_, _)),
                    "Set" => matches!(lhs.ty, IrType::Set(_)),
                    "Uint8Array" => lhs.ty == IrType::Bytes,
                    _ => false,
                };
                return Some(LoweredExpr::with_reactive(
                    IrExpr::ConstBool(matched),
                    IrType::Bool,
                    lhs.reactive_signals,
                ));
            }
            diagnostics.push(FrontendDiagnostic::from_span(
                self.src,
                bin.span,
                "E0303",
                "`instanceof` requires a known built-in constructor name in view expressions",
            ));
            return None;
        }

        let lhs = self.lower_expr(&bin.left, diagnostics)?;
        let rhs = self.lower_expr(&bin.right, diagnostics)?;
        let mut reactive_signals = lhs.reactive_signals;
        reactive_signals.extend(rhs.reactive_signals);

        if bin.operator == BinaryOperator::Exponential {
            let lhs_f64 = promote_to_f64(lhs.expr, lhs.ty);
            let rhs_f64 = promote_to_f64(rhs.expr, rhs.ty);
            return Some(LoweredExpr::with_reactive(
                IrExpr::BinOp {
                    op: BinOpKind::Pow,
                    lhs: Box::new(lhs_f64),
                    rhs: Box::new(rhs_f64),
                    ty: IrType::F64,
                },
                IrType::F64,
                reactive_signals,
            ));
        }

        if bin.operator == BinaryOperator::ShiftRightZeroFill {
            return Some(LoweredExpr::with_reactive(
                IrExpr::BinOp {
                    op: BinOpKind::UShr,
                    lhs: Box::new(lhs.expr),
                    rhs: Box::new(rhs.expr),
                    ty: IrType::F64,
                },
                IrType::F64,
                reactive_signals,
            ));
        }

        if bin.operator == BinaryOperator::Division {
            let lhs_f64 = promote_to_f64(lhs.expr, lhs.ty);
            let rhs_f64 = promote_to_f64(rhs.expr, rhs.ty);
            return Some(LoweredExpr::with_reactive(
                IrExpr::BinOp {
                    op: BinOpKind::Div,
                    lhs: Box::new(lhs_f64),
                    rhs: Box::new(rhs_f64),
                    ty: IrType::F64,
                },
                IrType::F64,
                reactive_signals,
            ));
        }

        if bin.operator == BinaryOperator::Addition
            && (lhs.ty == IrType::Utf8Str || rhs.ty == IrType::Utf8Str)
        {
            return Some(LoweredExpr::with_reactive(
                IrExpr::StrConcat(vec![lhs.expr, rhs.expr]),
                IrType::Utf8Str,
                reactive_signals,
            ));
        }

        let op = match bin.operator {
            BinaryOperator::Addition => BinOpKind::Add,
            BinaryOperator::Subtraction => BinOpKind::Sub,
            BinaryOperator::Multiplication => BinOpKind::Mul,
            BinaryOperator::Remainder => BinOpKind::Rem,
            BinaryOperator::BitwiseAnd => BinOpKind::BitAnd,
            BinaryOperator::BitwiseOR => BinOpKind::BitOr,
            BinaryOperator::BitwiseXOR => BinOpKind::BitXor,
            BinaryOperator::ShiftLeft => BinOpKind::Shl,
            BinaryOperator::ShiftRight => BinOpKind::Shr,
            BinaryOperator::Equality | BinaryOperator::StrictEquality => BinOpKind::Eq,
            BinaryOperator::Inequality | BinaryOperator::StrictInequality => BinOpKind::Ne,
            BinaryOperator::LessThan => BinOpKind::Lt,
            BinaryOperator::LessEqualThan => BinOpKind::Le,
            BinaryOperator::GreaterThan => BinOpKind::Gt,
            BinaryOperator::GreaterEqualThan => BinOpKind::Ge,
            _ => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    bin.span,
                    "E0303",
                    "unsupported binary operator in view or `@pure` expression",
                ));
                return None;
            }
        };

        let is_cmp = matches!(
            op,
            BinOpKind::Eq
                | BinOpKind::Ne
                | BinOpKind::Lt
                | BinOpKind::Le
                | BinOpKind::Gt
                | BinOpKind::Ge
        );

        let (lhs_e, rhs_e, common_ty) = align_numeric_pair(lhs.expr, lhs.ty, rhs.expr, rhs.ty);
        let result_ty = if is_cmp { IrType::Bool } else { common_ty };

        Some(LoweredExpr::with_reactive(
            IrExpr::BinOp {
                op,
                lhs: Box::new(lhs_e),
                rhs: Box::new(rhs_e),
                ty: result_ty,
            },
            result_ty,
            reactive_signals,
        ))
    }

    fn lower_truncated_division(
        &mut self,
        div: &oxc_ast::ast::BinaryExpression<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        let lhs = self.lower_expr(&div.left, diagnostics)?;
        let rhs = self.lower_expr(&div.right, diagnostics)?;
        let mut reactive_signals = lhs.reactive_signals;
        reactive_signals.extend(rhs.reactive_signals);

        let (lhs_e, rhs_e, common_ty) = align_numeric_pair(lhs.expr, lhs.ty, rhs.expr, rhs.ty);
        let result_ty = match common_ty {
            IrType::I64 => IrType::I64,
            _ => IrType::I32,
        };
        let div_expr = IrExpr::BinOp {
            op: BinOpKind::Div,
            lhs: Box::new(lhs_e),
            rhs: Box::new(rhs_e),
            ty: common_ty,
        };
        Some(LoweredExpr::with_reactive(
            IrExpr::UnaryOp {
                op: UnaryOpKind::Trunc,
                expr: Box::new(div_expr),
                ty: result_ty,
            },
            result_ty,
            reactive_signals,
        ))
    }

    fn lower_call_expr(
        &mut self,
        call: &oxc_ast::ast::CallExpression<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        match unwrap_parens(&call.callee) {
            Expression::StaticMemberExpression(member) => {
                let method = member.property.name.as_str();
                if let Expression::Identifier(obj_id) = unwrap_parens(&member.object)
                    && obj_id.name.as_str() == "Math"
                {
                    if method == "trunc" {
                        let Some(first_arg) = call.arguments.first() else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                call.span,
                                "E0303",
                                "`Math.trunc()` requires an argument",
                            ));
                            return None;
                        };
                        let Some(arg) = first_arg.as_expression() else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                first_arg.span(),
                                "E0303",
                                "`Math.trunc()` does not support spread arguments",
                            ));
                            return None;
                        };
                        if let Expression::BinaryExpression(div) = unwrap_parens(arg)
                            && div.operator == BinaryOperator::Division
                        {
                            return self.lower_truncated_division(div, diagnostics);
                        }
                        let inner = self.lower_expr(arg, diagnostics)?;
                        return Some(LoweredExpr::with_reactive(
                            IrExpr::UnaryOp {
                                op: UnaryOpKind::Trunc,
                                expr: Box::new(inner.expr),
                                ty: IrType::I32,
                            },
                            IrType::I32,
                            inner.reactive_signals,
                        ));
                    }
                    let math_op = match method {
                        "floor" => Some(BuiltinOp::MathFloor),
                        "ceil" => Some(BuiltinOp::MathCeil),
                        "round" => Some(BuiltinOp::MathRound),
                        "abs" => Some(BuiltinOp::MathAbs),
                        "min" => Some(BuiltinOp::MathMin),
                        "max" => Some(BuiltinOp::MathMax),
                        _ => None,
                    };
                    if let Some(op) = math_op {
                        let mut args = Vec::with_capacity(call.arguments.len());
                        let mut reactive = BTreeSet::new();
                        for a in &call.arguments {
                            let Some(e) = a.as_expression() else {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    a.span(),
                                    "E0303",
                                    format!("`Math.{method}()` does not support spread arguments"),
                                ));
                                return None;
                            };
                            let lowered = self.lower_expr(e, diagnostics)?;
                            reactive.extend(lowered.reactive_signals);
                            args.push(promote_to_f64(lowered.expr, lowered.ty));
                        }
                        return Some(LoweredExpr::with_reactive(
                            IrExpr::CallBuiltin {
                                op,
                                args,
                                ret_ty: IrType::F64,
                            },
                            IrType::F64,
                            reactive,
                        ));
                    }
                }

                let recv = self.lower_expr(&member.object, diagnostics)?;
                let (is_opt_recv, inner_recv_ty) = match recv.ty {
                    IrType::Option(oid) => (true, self.ctx.schemas.resolve_type_id(oid)?),
                    other => (member.optional || call.optional, other),
                };
                if matches!(inner_recv_ty, IrType::Utf8Str | IrType::TrustedHtml) {
                    let str_builtin = match method {
                        "trim" => Some((BuiltinOp::StrTrim, IrType::Utf8Str)),
                        "trimStart" => Some((BuiltinOp::StrTrimStart, IrType::Utf8Str)),
                        "trimEnd" => Some((BuiltinOp::StrTrimEnd, IrType::Utf8Str)),
                        "toLowerCase" => Some((BuiltinOp::StrToLowerCase, IrType::Utf8Str)),
                        "toUpperCase" => Some((BuiltinOp::StrToUpperCase, IrType::Utf8Str)),
                        "includes" => Some((BuiltinOp::StrIncludes, IrType::Bool)),
                        "startsWith" => Some((BuiltinOp::StrStartsWith, IrType::Bool)),
                        "endsWith" => Some((BuiltinOp::StrEndsWith, IrType::Bool)),
                        "slice" => Some((BuiltinOp::StrSlice, IrType::Utf8Str)),
                        "replace" => Some((BuiltinOp::StrReplace, IrType::Utf8Str)),
                        "split" => {
                            let str_id = self.ctx.schemas.intern_type(IrType::Utf8Str);
                            Some((BuiltinOp::StrSplit, IrType::List(str_id)))
                        }
                        _ => None,
                    };
                    if let Some((op, ret_ty)) = str_builtin {
                        let recv_guard = is_opt_recv.then(|| recv.expr.clone());
                        let mut args = Vec::with_capacity(call.arguments.len() + 1);
                        let mut reactive = recv.reactive_signals;
                        args.push(recv.expr);
                        for a in &call.arguments {
                            let Some(e) = a.as_expression() else {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    a.span(),
                                    "E0303",
                                    format!("`.{method}()` does not support spread arguments"),
                                ));
                                return None;
                            };
                            let lowered = self.lower_expr(e, diagnostics)?;
                            reactive.extend(lowered.reactive_signals);
                            args.push(lowered.expr);
                        }
                        let call_expr = IrExpr::CallBuiltin { op, args, ret_ty };
                        if let Some(guard_expr) = recv_guard {
                            let opt_ret_ty = self.option_of(ret_ty);
                            return Some(LoweredExpr::with_reactive(
                                IrExpr::Ternary {
                                    cond: Box::new(IrExpr::IsSome(Box::new(guard_expr))),
                                    then_expr: Box::new(call_expr),
                                    else_expr: Box::new(IrExpr::ConstNull),
                                    ty: opt_ret_ty,
                                },
                                opt_ret_ty,
                                reactive,
                            ));
                        }
                        return Some(LoweredExpr::with_reactive(call_expr, ret_ty, reactive));
                    }
                }
                if let IrType::List(elem_id) = inner_recv_ty {
                    let arr_builtin = match method {
                        "join" => Some((BuiltinOp::ArrJoin, IrType::Utf8Str)),
                        "includes" => Some((BuiltinOp::ArrIncludes, IrType::Bool)),
                        "slice" => Some((BuiltinOp::ArrSlice, inner_recv_ty)),
                        "at" => Some((BuiltinOp::ArrAt, IrType::Option(elem_id))),
                        _ => None,
                    };
                    if let Some((op, ret_ty)) = arr_builtin {
                        let recv_guard = is_opt_recv.then(|| recv.expr.clone());
                        let mut args = Vec::with_capacity(call.arguments.len() + 1);
                        let mut reactive = recv.reactive_signals;
                        args.push(recv.expr);
                        for a in &call.arguments {
                            let Some(e) = a.as_expression() else {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    a.span(),
                                    "E0303",
                                    format!("`.{method}()` does not support spread arguments"),
                                ));
                                return None;
                            };
                            let lowered = self.lower_expr(e, diagnostics)?;
                            reactive.extend(lowered.reactive_signals);
                            args.push(lowered.expr);
                        }
                        let call_expr = IrExpr::CallBuiltin { op, args, ret_ty };
                        if let Some(guard_expr) = recv_guard {
                            let opt_ret_ty = self.option_of(ret_ty);
                            return Some(LoweredExpr::with_reactive(
                                IrExpr::Ternary {
                                    cond: Box::new(IrExpr::IsSome(Box::new(guard_expr))),
                                    then_expr: Box::new(call_expr),
                                    else_expr: Box::new(IrExpr::ConstNull),
                                    ty: opt_ret_ty,
                                },
                                opt_ret_ty,
                                reactive,
                            ));
                        }
                        return Some(LoweredExpr::with_reactive(call_expr, ret_ty, reactive));
                    }
                }
                if method == "toFixed" {
                    if !inner_recv_ty.is_numeric() {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            call.span,
                            "E0303",
                            format!(
                                "`.toFixed()` requires a numeric receiver, got `{}`",
                                self.ctx.schemas.display_type(recv.ty)
                            ),
                        ));
                        return None;
                    }
                    let digits = if let Some(first_arg) = call.arguments.first() {
                        let Some(arg_expr) = first_arg.as_expression() else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                first_arg.span(),
                                "E0303",
                                "`.toFixed()` does not support spread arguments",
                            ));
                            return None;
                        };
                        match unwrap_parens(arg_expr) {
                            Expression::NumericLiteral(n)
                                if n.value.fract() == 0.0 && (0.0..=20.0).contains(&n.value) =>
                            {
                                n.value as u8
                            }
                            _ => {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    arg_expr.span(),
                                    "E0303",
                                    "`.toFixed()` requires a constant integer digit count between 0 and 20",
                                ));
                                return None;
                            }
                        }
                    } else {
                        0
                    };
                    let recv_guard = is_opt_recv.then(|| recv.expr.clone());
                    let val_f64 = promote_to_f64(recv.expr, inner_recv_ty);
                    let fmt_expr = IrExpr::FormatFixed {
                        val: Box::new(val_f64),
                        digits,
                    };
                    if let Some(guard_expr) = recv_guard {
                        let opt_str = self.option_of(IrType::Utf8Str);
                        return Some(LoweredExpr::with_reactive(
                            IrExpr::Ternary {
                                cond: Box::new(IrExpr::IsSome(Box::new(guard_expr))),
                                then_expr: Box::new(fmt_expr),
                                else_expr: Box::new(IrExpr::ConstNull),
                                ty: opt_str,
                            },
                            opt_str,
                            recv.reactive_signals,
                        ));
                    }
                    return Some(LoweredExpr::with_reactive(
                        fmt_expr,
                        IrType::Utf8Str,
                        recv.reactive_signals,
                    ));
                }

                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    call.span,
                    "E0303",
                    format!(
                        "method call `.{method}()` is not allowed in synchronous view or `@pure` paths"
                    ),
                ));
                None
            }
            Expression::Identifier(id) => {
                if call.optional {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        call.span,
                        "E0303",
                        "optional function calls are not supported in synchronous view or `@pure` paths",
                    ));
                    return None;
                }
                if let Some((op, ret_ty)) = match id.name.as_str() {
                    "Number" => Some((BuiltinOp::ToNumber, IrType::F64)),
                    "String" => Some((BuiltinOp::ToString, IrType::Utf8Str)),
                    "Boolean" => Some((BuiltinOp::ToBoolean, IrType::Bool)),
                    "encodeURIComponent" => Some((BuiltinOp::EncodeUriComponent, IrType::Utf8Str)),
                    _ => None,
                } {
                    let mut args = Vec::with_capacity(call.arguments.len());
                    let mut reactive = BTreeSet::new();
                    if let Some(first_arg) = call.arguments.first() {
                        let Some(first) = first_arg.as_expression() else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                first_arg.span(),
                                "E0303",
                                format!("`{}()` does not support spread arguments", id.name),
                            ));
                            return None;
                        };
                        let lowered = self.lower_expr(first, diagnostics)?;
                        reactive.extend(lowered.reactive_signals);
                        args.push(lowered.expr);
                    }
                    return Some(LoweredExpr::with_reactive(
                        IrExpr::CallBuiltin { op, args, ret_ty },
                        ret_ty,
                        reactive,
                    ));
                }
                if let Some(fn_id) = self.lookup_pure_fn(id.name.as_str()) {
                    let pure = &self.ctx.pure_entries[fn_id.0 as usize];
                    if call.arguments.len() != pure.params.len() {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            self.src,
                            call.span,
                            "E0303",
                            format!(
                                "`@pure` function `{}` expects {} argument(s), got {}",
                                pure.name,
                                pure.params.len(),
                                call.arguments.len()
                            ),
                        ));
                        return None;
                    }
                    let mut args = Vec::with_capacity(call.arguments.len());
                    let mut reactive_signals = BTreeSet::new();
                    for (idx, arg) in call.arguments.iter().enumerate() {
                        let Some(e) = arg.as_expression() else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                arg.span(),
                                "E0303",
                                "spread arguments are not supported in `@pure` function calls",
                            ));
                            return None;
                        };
                        let target_ty = pure.params[idx].ty;
                        if is_nullish_literal(unwrap_ts_wrappers(e)) {
                            if !matches!(target_ty, IrType::Option(_)) {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.src,
                                    e.span(),
                                    "E0303",
                                    format!(
                                        "argument `{}` of `@pure` function `{}` is not nullable (expected `{}`)",
                                        pure.params[idx].name,
                                        pure.name,
                                        self.ctx.schemas.display_type(target_ty),
                                    ),
                                ));
                                return None;
                            }
                            args.push(IrExpr::ConstNull);
                            continue;
                        }
                        let lowered =
                            self.lower_expr_with_expected(e, Some(target_ty), diagnostics)?;
                        reactive_signals.extend(lowered.reactive_signals);
                        let (expected_inner, compatible) = if let IrType::Option(inner_id) =
                            target_ty
                            && !matches!(lowered.ty, IrType::Option(_))
                            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
                        {
                            (inner_ty, is_type_assignable(lowered.ty, inner_ty))
                        } else {
                            (target_ty, is_type_assignable(lowered.ty, target_ty))
                        };
                        if !compatible {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.src,
                                e.span(),
                                "E0303",
                                format!(
                                    "argument `{}` of `@pure` function `{}` expected `{}`, got `{}`",
                                    pure.params[idx].name,
                                    pure.name,
                                    self.ctx.schemas.display_type(target_ty),
                                    self.ctx.schemas.display_type(lowered.ty),
                                ),
                            ));
                            return None;
                        }
                        args.push(coerce_expr_to_type(
                            lowered.expr,
                            lowered.ty,
                            expected_inner,
                        ));
                    }
                    return Some(LoweredExpr::with_reactive(
                        IrExpr::PureCall {
                            fn_id,
                            args,
                            ret_ty: pure.ret_ty,
                        },
                        pure.ret_ty,
                        reactive_signals,
                    ));
                }

                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    call.span,
                    "E0303",
                    format!(
                        "function `{}` is not marked `@pure` and cannot be called in synchronous view paths",
                        id.name
                    ),
                ));
                None
            }
            _ => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    call.span,
                    "E0303",
                    "unsupported call expression in synchronous view or `@pure` path",
                ));
                None
            }
        }
    }

    fn lower_static_member_on_obj(
        &mut self,
        obj: LoweredExpr,
        prop_name: &str,
        optional: bool,
        span: oxc_span::Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        let (is_opt_obj, inner_ty) = match obj.ty {
            IrType::Option(oid) => (true, self.ctx.schemas.resolve_type_id(oid)?),
            other => (optional, other),
        };
        match inner_ty {
            _ if (matches!(
                inner_ty,
                IrType::List(_) | IrType::Bytes | IrType::Tuple(_) | IrType::Utf8Str
            ) && prop_name == "length")
                || (matches!(inner_ty, IrType::Map(_, _) | IrType::Set(_))
                    && prop_name == "size") =>
            {
                if is_opt_obj {
                    let opt_i32 = self.option_of(IrType::I32);
                    Some(LoweredExpr::with_reactive(
                        IrExpr::Ternary {
                            cond: Box::new(IrExpr::IsSome(Box::new(obj.expr.clone()))),
                            then_expr: Box::new(IrExpr::CollectionLen(Box::new(obj.expr))),
                            else_expr: Box::new(IrExpr::ConstNull),
                            ty: opt_i32,
                        },
                        opt_i32,
                        obj.reactive_signals,
                    ))
                } else {
                    Some(LoweredExpr::with_reactive(
                        IrExpr::CollectionLen(Box::new(obj.expr)),
                        IrType::I32,
                        obj.reactive_signals,
                    ))
                }
            }
            IrType::Struct(sid) => {
                if let Some(schema) = self.ctx.schemas.get_struct(sid) {
                    if let Some((f_idx, field)) = schema
                        .fields
                        .iter()
                        .enumerate()
                        .find(|(_, f)| f.name == prop_name)
                    {
                        if is_opt_obj {
                            let res_ty = self.option_of(field.ty);
                            return Some(LoweredExpr::with_reactive(
                                IrExpr::OptionalField {
                                    base: Box::new(obj.expr),
                                    field_idx: f_idx as u16,
                                    ty: res_ty,
                                },
                                res_ty,
                                obj.reactive_signals,
                            ));
                        }
                        return Some(LoweredExpr::with_reactive(
                            IrExpr::Field {
                                base: Box::new(obj.expr),
                                field_idx: f_idx as u16,
                                ty: field.ty,
                            },
                            field.ty,
                            obj.reactive_signals,
                        ));
                    }
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        span,
                        "E0303",
                        format!("unknown field `{prop_name}` on struct `{}`", schema.name),
                    ));
                    return None;
                }
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    span,
                    "E0303",
                    format!("unknown field `{prop_name}` on struct schema #{sid}"),
                ));
                None
            }
            other => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    span,
                    "E0303",
                    format!(
                        "property `.{prop_name}` is not supported on type `{}` in view expression",
                        self.ctx.schemas.display_type(other),
                    ),
                ));
                None
            }
        }
    }

    fn lower_computed_member(
        &mut self,
        object: &Expression<'_>,
        index_expr: &Expression<'_>,
        optional: bool,
        span: oxc_span::Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        let base = self.lower_expr(object, diagnostics)?;
        let idx = self.lower_expr(index_expr, diagnostics)?;
        let mut reactive = base.reactive_signals;
        reactive.extend(idx.reactive_signals);

        let (is_opt_base, inner_ty) = match base.ty {
            IrType::Option(oid) => (true, self.ctx.schemas.resolve_type_id(oid)?),
            other => (optional, other),
        };

        let res_ty = match inner_ty {
            IrType::Tuple(sid) => {
                let const_i = match idx.expr {
                    IrExpr::ConstI32(i) if i >= 0 => Some(i as usize),
                    IrExpr::ConstI64(i) if i >= 0 => Some(i as usize),
                    IrExpr::ConstF64(f) if f >= 0.0 && f.fract() == 0.0 => Some(f as usize),
                    _ => None,
                };
                let Some(i) = const_i else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        span,
                        "E0303",
                        "tuple indexing requires a constant non-negative integer index",
                    ));
                    return None;
                };
                let elem_ty = self
                    .ctx
                    .schemas
                    .get_tuple(sid)
                    .and_then(|t| t.elements.get(i).copied())
                    .and_then(|tid| self.ctx.schemas.resolve_type_id(tid));
                let Some(elem_ty) = elem_ty else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.src,
                        span,
                        "E0303",
                        format!("tuple index `{i}` is out of bounds"),
                    ));
                    return None;
                };
                if is_opt_base {
                    self.option_of(elem_ty)
                } else {
                    elem_ty
                }
            }
            IrType::List(elem_id) => IrType::Option(elem_id),
            IrType::Map(_, val_id) => IrType::Option(val_id),
            IrType::Utf8Str | IrType::TrustedHtml => self.option_of(IrType::Utf8Str),
            other => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    span,
                    "E0303",
                    format!(
                        "indexing is not supported on type `{}` in view expression",
                        self.ctx.schemas.display_type(other),
                    ),
                ));
                return None;
            }
        };

        let expr = if is_opt_base {
            IrExpr::OptionalIndex {
                base: Box::new(base.expr),
                index: Box::new(idx.expr),
                ty: res_ty,
            }
        } else {
            IrExpr::Index {
                base: Box::new(base.expr),
                index: Box::new(idx.expr),
                ty: res_ty,
            }
        };

        Some(LoweredExpr::with_reactive(expr, res_ty, reactive))
    }

    fn lower_chain_element(
        &mut self,
        elem: &ChainElement<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        match elem {
            ChainElement::StaticMemberExpression(mem) => {
                let obj = self.lower_expr(&mem.object, diagnostics)?;
                let is_opt = mem.optional || matches!(obj.ty, IrType::Option(_));
                self.lower_static_member_on_obj(
                    obj,
                    mem.property.name.as_str(),
                    is_opt,
                    mem.span,
                    diagnostics,
                )
            }
            ChainElement::ComputedMemberExpression(mem) => self.lower_computed_member(
                &mem.object,
                &mem.expression,
                mem.optional,
                mem.span,
                diagnostics,
            ),
            ChainElement::CallExpression(call) => self.lower_call_expr(call, diagnostics),
            ChainElement::TSNonNullExpression(nn) => {
                let inner = self.lower_expr(&nn.expression, diagnostics)?;
                let ty = match inner.ty {
                    IrType::Option(tid) => {
                        self.ctx.schemas.resolve_type_id(tid).unwrap_or(inner.ty)
                    }
                    other => other,
                };
                Some(LoweredExpr { ty, ..inner })
            }
            ChainElement::PrivateFieldExpression(pf) => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    self.src,
                    pf.span,
                    "E0303",
                    "private field access is not supported in view expressions",
                ));
                None
            }
        }
    }

    pub(super) fn unify_branch_types(
        &self,
        then_expr: IrExpr,
        then_ty: IrType,
        else_expr: IrExpr,
        else_ty: IrType,
    ) -> (IrExpr, IrExpr, IrType) {
        if matches!(then_expr, IrExpr::ConstNull) {
            return (then_expr, else_expr, self.option_of(else_ty));
        }
        if matches!(else_expr, IrExpr::ConstNull) {
            return (then_expr, else_expr, self.option_of(then_ty));
        }
        if then_ty == else_ty {
            return (then_expr, else_expr, then_ty);
        }
        if then_ty.is_numeric() && else_ty.is_numeric() {
            return align_numeric_pair(then_expr, then_ty, else_expr, else_ty);
        }
        if matches!(then_ty, IrType::Option(_)) {
            return (then_expr, else_expr, then_ty);
        }
        if matches!(else_ty, IrType::Option(_)) {
            return (then_expr, else_expr, else_ty);
        }
        (then_expr, else_expr, then_ty)
    }
}

enum AsTargetKind {
    Const,
    Compatible { expected: IrType, nullable: bool },
    Unsupported,
}

fn classify_non_simple_as_target(module: &ParsedModule<'_>, ts_ty: &TSType<'_>) -> AsTargetKind {
    match ts_ty {
        TSType::TSParenthesizedType(p) => classify_non_simple_as_target(module, &p.type_annotation),
        TSType::TSTypeOperatorType(op) if op.operator == TSTypeOperatorOperator::Readonly => {
            classify_non_simple_as_target(module, &op.type_annotation)
        }
        TSType::TSTypeReference(tr)
            if matches!(
                &tr.type_name,
                oxc_ast::ast::TSTypeName::IdentifierReference(id) if id.name.as_str() == "const"
            ) =>
        {
            AsTargetKind::Const
        }
        TSType::TSLiteralType(lit) => match &lit.literal {
            TSLiteral::StringLiteral(_) | TSLiteral::TemplateLiteral(_) => {
                AsTargetKind::Compatible {
                    expected: IrType::Utf8Str,
                    nullable: false,
                }
            }
            TSLiteral::BooleanLiteral(_) => AsTargetKind::Compatible {
                expected: IrType::Bool,
                nullable: false,
            },
            TSLiteral::NumericLiteral(_) | TSLiteral::UnaryExpression(_) => {
                AsTargetKind::Compatible {
                    expected: IrType::F64,
                    nullable: false,
                }
            }
            TSLiteral::BigIntLiteral(_) => AsTargetKind::Compatible {
                expected: IrType::I64,
                nullable: false,
            },
        },
        TSType::TSUnionType(union) => {
            let mut nullable = false;
            let mut non_nullish = Vec::new();
            for member in &union.types {
                match member {
                    TSType::TSNullKeyword(_) | TSType::TSUndefinedKeyword(_) => nullable = true,
                    other => non_nullish.push(other),
                }
            }
            if non_nullish.is_empty() {
                return AsTargetKind::Unsupported;
            }
            if non_nullish.len() == 1 {
                if let Some(simple) = resolve_simple_signal_type(module, non_nullish[0]) {
                    return AsTargetKind::Compatible {
                        expected: simple,
                        nullable,
                    };
                }
                if let AsTargetKind::Compatible { expected, .. } =
                    classify_non_simple_as_target(module, non_nullish[0])
                {
                    return AsTargetKind::Compatible { expected, nullable };
                }
                return AsTargetKind::Unsupported;
            }
            let all_string_literals = non_nullish.iter().all(|m| {
                matches!(
                    m,
                    TSType::TSLiteralType(lit)
                        if matches!(lit.literal, TSLiteral::StringLiteral(_) | TSLiteral::TemplateLiteral(_))
                )
            });
            if all_string_literals {
                AsTargetKind::Compatible {
                    expected: IrType::Utf8Str,
                    nullable,
                }
            } else {
                AsTargetKind::Unsupported
            }
        }
        _ => AsTargetKind::Unsupported,
    }
}
