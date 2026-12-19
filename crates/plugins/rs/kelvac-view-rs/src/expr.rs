use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use kelvac_ir::{BinOpKind, BuiltinOp, IrExpr, IrType, LocalId, UnaryOpKind};

use crate::emit::RustViewEmitter;

pub(crate) struct ExprCtx<'a> {
    pub(crate) props_type: Option<IrType>,
    pub(crate) local_types: &'a HashMap<LocalId, IrType>,
    pub(crate) borrowed_locals: &'a HashSet<LocalId>,
}

impl RustViewEmitter<'_> {
    pub(crate) fn infer_expr_type(&self, expr: &IrExpr, ctx: &ExprCtx<'_>) -> Option<IrType> {
        if matches!(expr, IrExpr::Props) {
            return ctx.props_type;
        }
        if let Some(props_ty) = ctx.props_type
            && let Some(ty) = expr.infer_type(
                props_ty,
                &self.structs_by_id,
                &self.fns_by_id,
                ctx.local_types,
            )
        {
            return Some(ty);
        }
        match expr {
            IrExpr::ConstNull => None,
            IrExpr::ConstBool(_) | IrExpr::IsSome(_) | IrExpr::ToBool(_) => Some(IrType::Bool),
            IrExpr::ConstI32(_) | IrExpr::CollectionLen(_) => Some(IrType::I32),
            IrExpr::ConstI64(_) => Some(IrType::I64),
            IrExpr::ConstF64(_) => Some(IrType::F64),
            IrExpr::ConstStr(_)
            | IrExpr::FormatFixed { .. }
            | IrExpr::StrConcat(_)
            | IrExpr::TypeOf(_) => Some(IrType::Utf8Str),
            IrExpr::Props => ctx.props_type,
            IrExpr::Local(id) => ctx.local_types.get(id).copied(),
            IrExpr::Field { ty, .. }
            | IrExpr::OptionalField { ty, .. }
            | IrExpr::Cast { target_ty: ty, .. }
            | IrExpr::BinOp { ty, .. }
            | IrExpr::UnaryOp { ty, .. }
            | IrExpr::PureCall { ret_ty: ty, .. }
            | IrExpr::NullishCoalesce { ty, .. }
            | IrExpr::Ternary { ty, .. }
            | IrExpr::ListLit { ty, .. }
            | IrExpr::Index { ty, .. }
            | IrExpr::OptionalIndex { ty, .. }
            | IrExpr::CallBuiltin { ret_ty: ty, .. } => Some(*ty),
            IrExpr::StructLit { schema_id, .. } => Some(IrType::Struct(*schema_id)),
        }
    }

    pub(crate) fn emit_expr_str_ref(&self, expr: &IrExpr, ctx: &ExprCtx<'_>) -> String {
        if matches!(expr, IrExpr::ConstNull) {
            return "\"\"".to_owned();
        }
        if let IrExpr::ConstStr(s) = expr {
            return format!("{s:?}");
        }

        let ty = self.infer_expr_type(expr, ctx);
        match ty {
            Some(IrType::Utf8Str | IrType::TrustedHtml) => match expr {
                IrExpr::Local(id) => format!("l{}.as_str()", id.0),
                IrExpr::Field { .. } => format!("{}.as_str()", self.emit_expr_ref(expr, ctx)),
                _ => format!("({}).as_str()", self.emit_expr_owned(expr, ty, ctx)),
            },
            Some(IrType::Option(inner_id)) => {
                let raw_ref = self.emit_expr_ref(expr, ctx);
                let eref = strip_outer_parens(&raw_ref);
                match self.ir.resolve_type(inner_id) {
                    Some(IrType::Utf8Str | IrType::TrustedHtml) => {
                        format!("match {eref} {{ Some(__v) => __v.as_str(), None => \"\" }}")
                    }
                    Some(
                        IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 | IrType::Timestamp,
                    ) => {
                        format!(
                            "&match {eref} {{ Some(__v) => format!(\"{{__v}}\"), None => String::new() }}"
                        )
                    }
                    _ => {
                        format!(
                            "&match {eref} {{ Some(__v) => format!(\"{{__v:?}}\"), None => String::new() }}"
                        )
                    }
                }
            }
            Some(IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 | IrType::Timestamp) => {
                format!(
                    "&format!(\"{{}}\", {})",
                    self.emit_expr_owned(expr, ty, ctx)
                )
            }
            Some(_) => format!("&format!(\"{{:?}}\", {})", self.emit_expr_ref(expr, ctx)),
            None => format!(
                "&({})",
                self.emit_expr_owned(expr, Some(IrType::Utf8Str), ctx)
            ),
        }
    }

    pub(crate) fn emit_expr_ref(&self, expr: &IrExpr, ctx: &ExprCtx<'_>) -> String {
        match expr {
            IrExpr::Props => "props".to_owned(),
            IrExpr::Local(id) => {
                if ctx.borrowed_locals.contains(id) {
                    format!("l{}", id.0)
                } else {
                    format!("&l{}", id.0)
                }
            }
            IrExpr::Field {
                base,
                field_idx,
                ty,
            } => {
                let base_ref = self.emit_expr_ref(base, ctx);
                if let Some(IrType::Struct(sid)) = self.infer_expr_type(base, ctx)
                    && let Some(fnames) = self.names.struct_fields.get(&sid)
                    && let Some(fname) = fnames.get(usize::from(*field_idx))
                {
                    let boxed = self
                        .cyclic_struct_set
                        .contains(&(sid, usize::from(*field_idx)));
                    if boxed && !matches!(ty, IrType::Option(_)) {
                        return format!("(&*({base_ref}).{fname})");
                    }
                    return format!("(&({base_ref}).{fname})");
                }
                format!("&({})", self.emit_expr_owned(expr, Some(*ty), ctx))
            }
            _ => format!("&({})", self.emit_expr_owned(expr, None, ctx)),
        }
    }

    pub(crate) fn emit_expr_owned(
        &self,
        expr: &IrExpr,
        expected: Option<IrType>,
        ctx: &ExprCtx<'_>,
    ) -> String {
        if let Some(IrType::Option(inner_id)) = expected
            && !matches!(expr, IrExpr::ConstNull)
            && !matches!(self.infer_expr_type(expr, ctx), Some(IrType::Option(_)))
        {
            let inner_ty = self.ir.resolve_type(inner_id);
            let inner_code = self.emit_expr_owned(expr, inner_ty, ctx);
            return format!("Some({inner_code})");
        }

        let raw = match expr {
            IrExpr::ConstNull => "None".to_owned(),
            IrExpr::ConstBool(b) => b.to_string(),
            IrExpr::ConstI32(v) => format!("{v}_i32"),
            IrExpr::ConstI64(v) => format!("{v}_i64"),
            IrExpr::ConstF64(v) => format_f64_literal(*v),
            IrExpr::ConstStr(s) => {
                if expected == Some(IrType::TrustedHtml) {
                    format!("kelva::TrustedHtml::from(String::from({s:?}))")
                } else {
                    format!("String::from({s:?})")
                }
            }
            IrExpr::Props => "props.clone()".to_owned(),
            IrExpr::Local(id) => {
                let ty = ctx.local_types.get(id).copied();
                if ctx.borrowed_locals.contains(id) {
                    if ty.is_some_and(is_copy_type) {
                        format!("*l{}", id.0)
                    } else {
                        format!("(*l{}).clone()", id.0)
                    }
                } else if ty.is_some_and(is_copy_type) {
                    format!("l{}", id.0)
                } else {
                    format!("l{}.clone()", id.0)
                }
            }
            IrExpr::Field {
                base,
                field_idx,
                ty,
            } => {
                let base_ref = self.emit_expr_ref(base, ctx);
                if let Some(IrType::Struct(sid)) = self.infer_expr_type(base, ctx)
                    && let Some(fnames) = self.names.struct_fields.get(&sid)
                    && let Some(fname) = fnames.get(usize::from(*field_idx))
                {
                    let boxed = self
                        .cyclic_struct_set
                        .contains(&(sid, usize::from(*field_idx)));
                    emit_field_owned_access(&base_ref, fname, *ty, boxed)
                } else {
                    "Default::default()".to_owned()
                }
            }
            IrExpr::Cast {
                expr: inner,
                target_ty,
            } => {
                let inner_ty = self.infer_expr_type(inner, ctx);
                match target_ty {
                    IrType::I32 | IrType::I64 | IrType::F64 => {
                        let inner_code = self.emit_expr_owned(inner, inner_ty, ctx);
                        let rty = self.rust_type(*target_ty);
                        format!("({inner_code} as {rty})")
                    }
                    IrType::Bool => {
                        let inner_code = self.emit_expr_owned(inner, inner_ty, ctx);
                        match inner_ty {
                            Some(IrType::Bool) => inner_code,
                            Some(IrType::F64) => format!("({inner_code} != 0.0)"),
                            _ => format!("({inner_code} != 0)"),
                        }
                    }
                    IrType::Utf8Str => {
                        if matches!(inner_ty, Some(IrType::Utf8Str)) {
                            self.emit_expr_owned(inner, inner_ty, ctx)
                        } else if matches!(inner_ty, Some(IrType::TrustedHtml)) {
                            format!(
                                "{}.into_inner()",
                                self.emit_expr_owned(inner, inner_ty, ctx)
                            )
                        } else {
                            let inner_code = self.emit_expr_owned(inner, inner_ty, ctx);
                            format!("({inner_code}).to_string()")
                        }
                    }
                    IrType::TrustedHtml => {
                        if matches!(inner_ty, Some(IrType::TrustedHtml)) {
                            self.emit_expr_owned(inner, inner_ty, ctx)
                        } else if matches!(inner_ty, Some(IrType::Utf8Str)) {
                            format!(
                                "kelva::TrustedHtml::from({})",
                                self.emit_expr_owned(inner, inner_ty, ctx)
                            )
                        } else {
                            let inner_code = self.emit_expr_owned(inner, inner_ty, ctx);
                            format!("kelva::TrustedHtml::from(({inner_code}).to_string())")
                        }
                    }
                    _ => self.emit_expr_owned(inner, Some(*target_ty), ctx),
                }
            }
            IrExpr::BinOp { op, lhs, rhs, ty } => self.emit_binop(*op, lhs, rhs, *ty, ctx),
            IrExpr::UnaryOp {
                op,
                expr: inner,
                ty,
            } => self.emit_unaryop(*op, inner, *ty, ctx),
            IrExpr::FormatFixed { val, digits } => {
                let inner_ty = self.infer_expr_type(val, ctx);
                let v = self.emit_expr_owned(val, inner_ty, ctx);
                format!("kelva::ssr::format_fixed(({v}) as f64, {digits})")
            }
            IrExpr::StrConcat(parts) => {
                let mut code = String::from("{ let mut __s = String::new(); ");
                for part in parts {
                    let pty = self.infer_expr_type(part, ctx);
                    if matches!(
                        pty,
                        Some(
                            IrType::Bool
                                | IrType::I32
                                | IrType::I64
                                | IrType::F64
                                | IrType::Timestamp
                        )
                    ) {
                        let v = self.emit_expr_owned(part, pty, ctx);
                        let _ = write!(
                            code,
                            "{{ use std::fmt::Write as _; let _ = write!(__s, \"{{}}\", {v}); }} "
                        );
                    } else {
                        let sref = self.emit_expr_str_ref(part, ctx);
                        let _ = write!(code, "__s.push_str({sref}); ");
                    }
                }
                code.push_str("__s }");
                code
            }
            IrExpr::CollectionLen(inner) => {
                let iref = self.emit_expr_ref(inner, ctx);
                if matches!(self.infer_expr_type(inner, ctx), Some(IrType::TrustedHtml)) {
                    format!("(({iref}).as_str().len() as i32)")
                } else {
                    format!("(({iref}).len() as i32)")
                }
            }
            IrExpr::IsSome(inner) => {
                if matches!(inner.as_ref(), IrExpr::ConstNull) {
                    "false".to_owned()
                } else if matches!(self.infer_expr_type(inner, ctx), Some(IrType::Option(_))) {
                    let iref = self.emit_expr_ref(inner, ctx);
                    format!("({iref}).is_some()")
                } else {
                    "true".to_owned()
                }
            }
            IrExpr::PureCall { fn_id, args, .. } => {
                let fname = self
                    .names
                    .fn_names
                    .get(fn_id)
                    .map_or("unknown_pure_fn", String::as_str);
                let param_types: Vec<Option<IrType>> = self
                    .fns_by_id
                    .get(fn_id)
                    .map_or_default(|f| f.params.iter().map(|p| Some(p.ty)).collect());
                let rendered_args: Vec<String> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let pty = param_types.get(i).copied().flatten();
                        self.emit_expr_owned(a, pty, ctx)
                    })
                    .collect();
                format!("{fname}({})", rendered_args.join(", "))
            }
            IrExpr::StructLit { schema_id, fields } => {
                let sname = self
                    .names
                    .struct_names
                    .get(schema_id)
                    .map_or("()", String::as_str);
                let Some(schema) = self.structs_by_id.get(schema_id) else {
                    return format!("{sname} {{}}");
                };
                let fnames = self.names.struct_fields.get(schema_id);
                let mut rendered = Vec::with_capacity(schema.fields.len());
                for (idx, field) in schema.fields.iter().enumerate() {
                    let fname = fnames
                        .and_then(|names| names.get(idx))
                        .map_or(field.name.as_str(), String::as_str);
                    let fexpr = fields.get(idx).unwrap_or(&IrExpr::ConstNull);
                    let boxed = self.cyclic_struct_set.contains(&(*schema_id, idx));
                    let val_code = if boxed {
                        if let IrType::Option(inner_id) = field.ty {
                            if matches!(fexpr, IrExpr::ConstNull) {
                                "None".to_owned()
                            } else if matches!(
                                self.infer_expr_type(fexpr, ctx),
                                Some(IrType::Option(_))
                            ) {
                                let inner = self.emit_expr_owned(fexpr, Some(field.ty), ctx);
                                format!("({inner}).map(Box::new)")
                            } else {
                                let inner_ty = self.ir.resolve_type(inner_id);
                                let inner = self.emit_expr_owned(fexpr, inner_ty, ctx);
                                format!("Some(Box::new({inner}))")
                            }
                        } else {
                            let inner = self.emit_expr_owned(fexpr, Some(field.ty), ctx);
                            format!("Box::new({inner})")
                        }
                    } else {
                        self.emit_expr_owned(fexpr, Some(field.ty), ctx)
                    };
                    rendered.push(format!("{fname}: {val_code}"));
                }
                format!("{sname} {{ {} }}", rendered.join(", "))
            }
            IrExpr::ToBool(inner) => self.emit_truthy_expr(inner, ctx),
            IrExpr::NullishCoalesce { lhs, rhs, ty } => {
                if matches!(lhs.as_ref(), IrExpr::ConstNull) {
                    self.emit_expr_owned(rhs, Some(*ty), ctx)
                } else if let Some(IrType::Option(inner_id)) = self.infer_expr_type(lhs, ctx) {
                    let l_raw = self.emit_expr_owned(lhs, Some(IrType::Option(inner_id)), ctx);
                    let r_raw = self.emit_expr_owned(rhs, Some(*ty), ctx);
                    let l = strip_outer_parens(&l_raw);
                    let r = strip_outer_parens(&r_raw);
                    if matches!(ty, IrType::Option(_)) {
                        format!("match {l} {{ Some(__v) => Some(__v), None => {r} }}")
                    } else {
                        format!("match {l} {{ Some(__v) => __v, None => {r} }}")
                    }
                } else {
                    self.emit_expr_owned(lhs, Some(*ty), ctx)
                }
            }
            IrExpr::Ternary {
                cond,
                then_expr,
                else_expr,
                ty,
            } => {
                let c_raw = self.emit_truthy_expr(cond, ctx);
                let t_raw = self.emit_expr_owned(then_expr, Some(*ty), ctx);
                let e_raw = self.emit_expr_owned(else_expr, Some(*ty), ctx);
                let c = strip_outer_parens(&c_raw);
                let t = strip_outer_parens(&t_raw);
                let e = strip_outer_parens(&e_raw);
                format!("(if {c} {{ {t} }} else {{ {e} }})")
            }
            IrExpr::OptionalField {
                base,
                field_idx,
                ty,
            } => self.emit_optional_field(base, *field_idx, *ty, ctx),
            IrExpr::ListLit { items, ty } => {
                let elem_ty = match *ty {
                    IrType::List(elem_id) => {
                        self.ir.resolve_type(elem_id).unwrap_or(IrType::Utf8Str)
                    }
                    _ => IrType::Utf8Str,
                };
                if items.is_empty() {
                    let rty = self.rust_type(elem_ty);
                    format!("Vec::<{rty}>::new()")
                } else {
                    let rendered: Vec<String> = items
                        .iter()
                        .map(|it| self.emit_expr_owned(it, Some(elem_ty), ctx))
                        .collect();
                    format!("vec![{}]", rendered.join(", "))
                }
            }
            IrExpr::Index { base, index, ty } => self.emit_index(base, index, *ty, false, ctx),
            IrExpr::OptionalIndex { base, index, ty } => {
                self.emit_index(base, index, *ty, true, ctx)
            }
            IrExpr::TypeOf(inner) => {
                if matches!(inner.as_ref(), IrExpr::ConstNull) {
                    "String::from(\"undefined\")".to_owned()
                } else if let Some(IrType::Option(inner_id)) = self.infer_expr_type(inner, ctx) {
                    let tag = typeof_tag_for_type(self.ir.resolve_type(inner_id));
                    let iref = self.emit_expr_ref(inner, ctx);
                    format!(
                        "String::from(if ({iref}).is_some() {{ {tag:?} }} else {{ \"undefined\" }})"
                    )
                } else {
                    let tag = typeof_tag_for_type(self.infer_expr_type(inner, ctx));
                    format!("String::from({tag:?})")
                }
            }
            IrExpr::CallBuiltin { op, args, ret_ty } => self.emit_builtin(*op, args, *ret_ty, ctx),
        };

        if let Some(exp) = expected
            && let Some(actual) = self.infer_expr_type(expr, ctx)
            && exp != actual
            && exp.is_numeric()
            && actual.is_numeric()
        {
            let rty = self.rust_type(exp);
            return format!("(({raw}) as {rty})");
        }

        raw
    }

    fn emit_binop(
        &self,
        op: BinOpKind,
        lhs: &IrExpr,
        rhs: &IrExpr,
        ty: IrType,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let lty = self.infer_expr_type(lhs, ctx);
        let rty = self.infer_expr_type(rhs, ctx);

        if op == BinOpKind::Add && matches!(ty, IrType::Utf8Str | IrType::TrustedHtml) {
            let ls = self.emit_expr_str_ref(lhs, ctx);
            let rs = self.emit_expr_str_ref(rhs, ctx);
            if ty == IrType::TrustedHtml {
                return format!("kelva::TrustedHtml::from(format!(\"{{}}{{}}\", {ls}, {rs}))");
            }
            return format!("format!(\"{{}}{{}}\", {ls}, {rs})");
        }

        match op {
            BinOpKind::And | BinOpKind::Or => {
                if ty == IrType::Bool {
                    let sym = if op == BinOpKind::And { "&&" } else { "||" };
                    let l = self.emit_truthy_expr(lhs, ctx);
                    let r = self.emit_truthy_expr(rhs, ctx);
                    return format!("({l} {sym} {r})");
                }
                if op == BinOpKind::Or {
                    if let Some(IrType::Option(inner_id)) = lty
                        && !matches!(ty, IrType::Option(_))
                    {
                        let l = self.emit_expr_owned(lhs, lty, ctx);
                        let r = self.emit_expr_owned(rhs, Some(ty), ctx);
                        let inner_ty = self.ir.resolve_type(inner_id);
                        let check = truthy_var_check("__v", inner_ty);
                        return format!("match {l} {{ Some(__v) if {check} => __v, _ => {r} }}");
                    }
                    let l = self.emit_expr_owned(lhs, Some(ty), ctx);
                    let r = self.emit_expr_owned(rhs, Some(ty), ctx);
                    let check = truthy_var_check("__l", Some(ty));
                    return format!("{{ let __l = {l}; if {check} {{ __l }} else {{ {r} }} }}");
                }
                if matches!(ty, IrType::Option(_)) {
                    let l = self.emit_truthy_expr(lhs, ctx);
                    let r = self.emit_expr_owned(rhs, Some(ty), ctx);
                    return format!("(if {l} {{ {r} }} else {{ None }})");
                }
                if ty == IrType::Utf8Str && lty != Some(IrType::Utf8Str) {
                    let l = self.emit_truthy_expr(lhs, ctx);
                    let r = self.emit_expr_owned(rhs, Some(IrType::Utf8Str), ctx);
                    return format!("(if {l} {{ {r} }} else {{ String::new() }})");
                }
                let l = self.emit_expr_owned(lhs, Some(ty), ctx);
                let r = self.emit_expr_owned(rhs, Some(ty), ctx);
                let check = truthy_var_check("__l", Some(ty));
                format!("{{ let __l = {l}; if {check} {{ {r} }} else {{ __l }} }}")
            }
            BinOpKind::Eq
            | BinOpKind::Ne
            | BinOpKind::Lt
            | BinOpKind::Le
            | BinOpKind::Gt
            | BinOpKind::Ge => self.emit_comparison(op, lhs, rhs, lty, rty, ctx),
            BinOpKind::Shl | BinOpKind::Shr => {
                let sym = if op == BinOpKind::Shl { "<<" } else { ">>" };
                let int_ty = if ty == IrType::I64 {
                    IrType::I64
                } else {
                    IrType::I32
                };
                let mask = if int_ty == IrType::I64 { 63 } else { 31 };
                let l = self.emit_expr_owned(lhs, Some(int_ty), ctx);
                let r = self.emit_expr_owned(rhs, Some(IrType::I32), ctx);
                format!("({l} {sym} ((({r}) as u32) & {mask}))")
            }
            BinOpKind::UShr => {
                let l = self.emit_expr_owned(lhs, Some(IrType::I32), ctx);
                let r = self.emit_expr_owned(rhs, Some(IrType::I32), ctx);
                let rty = self.rust_type(ty);
                format!("(((({l}) as u32) >> ((({r}) as u32) & 31)) as {rty})")
            }
            BinOpKind::Pow => {
                let l = self.emit_expr_owned(lhs, Some(IrType::F64), ctx);
                let r = self.emit_expr_owned(rhs, Some(IrType::F64), ctx);
                if matches!(ty, IrType::I32 | IrType::I64) {
                    let rty = self.rust_type(ty);
                    format!("(({l}).powf({r}) as {rty})")
                } else {
                    format!("({l}).powf({r})")
                }
            }
            BinOpKind::BitAnd | BinOpKind::BitOr | BinOpKind::BitXor => {
                let sym = match op {
                    BinOpKind::BitAnd => "&",
                    BinOpKind::BitOr => "|",
                    BinOpKind::BitXor => "^",
                    _ => unreachable!(),
                };
                let int_ty = if ty == IrType::I64 {
                    IrType::I64
                } else {
                    IrType::I32
                };
                let l = self.emit_expr_owned(lhs, Some(int_ty), ctx);
                let r = self.emit_expr_owned(rhs, Some(int_ty), ctx);
                format!("({l} {sym} {r})")
            }
            BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul | BinOpKind::Div | BinOpKind::Rem => {
                let op_ty = if op == BinOpKind::Div && ty == IrType::F64 {
                    IrType::F64
                } else if ty.is_numeric() {
                    ty
                } else {
                    common_numeric_type(lty, rty).unwrap_or(IrType::F64)
                };
                let l = self.emit_expr_owned(lhs, Some(op_ty), ctx);
                let r = self.emit_expr_owned(rhs, Some(op_ty), ctx);
                if matches!(op_ty, IrType::I32 | IrType::I64) {
                    match op {
                        BinOpKind::Add => format!("({l}).wrapping_add({r})"),
                        BinOpKind::Sub => format!("({l}).wrapping_sub({r})"),
                        BinOpKind::Mul => format!("({l}).wrapping_mul({r})"),
                        BinOpKind::Div => format!(
                            "{{ let __l = {l}; let __r = {r}; if __r == 0 {{ 0 }} else {{ __l.wrapping_div(__r) }} }}"
                        ),
                        BinOpKind::Rem => format!(
                            "{{ let __l = {l}; let __r = {r}; if __r == 0 {{ 0 }} else {{ __l.wrapping_rem(__r) }} }}"
                        ),
                        _ => unreachable!(),
                    }
                } else {
                    let sym = match op {
                        BinOpKind::Add => "+",
                        BinOpKind::Sub => "-",
                        BinOpKind::Mul => "*",
                        BinOpKind::Div => "/",
                        BinOpKind::Rem => "%",
                        _ => unreachable!(),
                    };
                    format!("({l} {sym} {r})")
                }
            }
        }
    }

    fn emit_comparison(
        &self,
        op: BinOpKind,
        lhs: &IrExpr,
        rhs: &IrExpr,
        lty: Option<IrType>,
        rty: Option<IrType>,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let sym = match op {
            BinOpKind::Eq => "==",
            BinOpKind::Ne => "!=",
            BinOpKind::Lt => "<",
            BinOpKind::Le => "<=",
            BinOpKind::Gt => ">",
            BinOpKind::Ge => ">=",
            _ => unreachable!(),
        };
        let is_eq = op == BinOpKind::Eq;
        let is_ne = op == BinOpKind::Ne;

        match (
            matches!(lhs, IrExpr::ConstNull),
            matches!(rhs, IrExpr::ConstNull),
        ) {
            (true, true) => return if is_eq { "true" } else { "false" }.to_owned(),
            (true, false) => {
                if !is_eq && !is_ne {
                    return "false".to_owned();
                }
                if matches!(rty, Some(IrType::Option(_))) {
                    let rref = self.emit_expr_ref(rhs, ctx);
                    let method = if is_eq { "is_none" } else { "is_some" };
                    return format!("({rref}).{method}()");
                }
                return if is_ne { "true" } else { "false" }.to_owned();
            }
            (false, true) => {
                if !is_eq && !is_ne {
                    return "false".to_owned();
                }
                if matches!(lty, Some(IrType::Option(_))) {
                    let lref = self.emit_expr_ref(lhs, ctx);
                    let method = if is_eq { "is_none" } else { "is_some" };
                    return format!("({lref}).{method}()");
                }
                return if is_ne { "true" } else { "false" }.to_owned();
            }
            (false, false) => {}
        }

        match (lty, rty) {
            (Some(IrType::Option(l_id)), Some(IrType::Option(r_id))) => {
                let lref = self.emit_expr_ref(lhs, ctx);
                let rref = self.emit_expr_ref(rhs, ctx);
                let l_inner = self.ir.resolve_type(l_id);
                let r_inner = self.ir.resolve_type(r_id);
                if matches!(l_inner, Some(IrType::Utf8Str | IrType::TrustedHtml))
                    || matches!(r_inner, Some(IrType::Utf8Str | IrType::TrustedHtml))
                {
                    format!(
                        "(({lref}).as_ref().map(|__v| __v.as_str()) {sym} ({rref}).as_ref().map(|__v| __v.as_str()))"
                    )
                } else {
                    format!("(({lref}) {sym} ({rref}))")
                }
            }
            (Some(IrType::Option(inner_id)), other_ty) => {
                self.emit_opt_vs_val_comparison(sym, is_ne, lhs, inner_id, rhs, other_ty, true, ctx)
            }
            (other_ty, Some(IrType::Option(inner_id))) => self
                .emit_opt_vs_val_comparison(sym, is_ne, rhs, inner_id, lhs, other_ty, false, ctx),
            _ => {
                if matches!(lty, Some(IrType::Utf8Str | IrType::TrustedHtml))
                    || matches!(rty, Some(IrType::Utf8Str | IrType::TrustedHtml))
                {
                    let ls = self.emit_expr_str_ref(lhs, ctx);
                    let rs = self.emit_expr_str_ref(rhs, ctx);
                    format!("({ls} {sym} {rs})")
                } else if lty.is_some_and(IrType::is_numeric)
                    || rty.is_some_and(IrType::is_numeric)
                    || matches!(lty, Some(IrType::Bool | IrType::Timestamp))
                {
                    let cmp_ty = common_numeric_type(lty, rty);
                    let l = self.emit_expr_owned(lhs, cmp_ty, ctx);
                    let r = self.emit_expr_owned(rhs, cmp_ty, ctx);
                    format!("({l} {sym} {r})")
                } else {
                    let l = self.emit_expr_ref(lhs, ctx);
                    let r = self.emit_expr_ref(rhs, ctx);
                    format!("({l} {sym} {r})")
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_opt_vs_val_comparison(
        &self,
        sym: &str,
        is_ne: bool,
        opt_expr: &IrExpr,
        inner_id: kelvac_ir::TypeId,
        val_expr: &IrExpr,
        val_ty: Option<IrType>,
        opt_on_lhs: bool,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let opt_ref = self.emit_expr_ref(opt_expr, ctx);
        let opt_clean = strip_outer_parens(&opt_ref);
        let inner_ty = self.ir.resolve_type(inner_id);
        let none_val = if is_ne { "true" } else { "false" };

        let (opt_side, val_side) =
            if matches!(inner_ty, Some(IrType::Utf8Str | IrType::TrustedHtml))
                || matches!(val_ty, Some(IrType::Utf8Str | IrType::TrustedHtml))
            {
                (
                    "__v.as_str()".to_owned(),
                    self.emit_expr_str_ref(val_expr, ctx),
                )
            } else if inner_ty.is_some_and(IrType::is_numeric)
                || val_ty.is_some_and(IrType::is_numeric)
                || matches!(inner_ty, Some(IrType::Bool | IrType::Timestamp))
            {
                let cmp_ty = common_numeric_type(inner_ty, val_ty);
                let v_expr = match (inner_ty, cmp_ty) {
                    (Some(it), Some(ct)) if it != ct && it.is_numeric() && ct.is_numeric() => {
                        format!("(*__v as {})", self.rust_type(ct))
                    }
                    _ => "*__v".to_owned(),
                };
                let o_expr = self.emit_expr_owned(val_expr, cmp_ty, ctx);
                (v_expr, o_expr)
            } else {
                ("__v".to_owned(), self.emit_expr_ref(val_expr, ctx))
            };

        let cmp = if opt_on_lhs {
            format!("{opt_side} {sym} {val_side}")
        } else {
            format!("{val_side} {sym} {opt_side}")
        };
        format!("match {opt_clean} {{ Some(__v) => {cmp}, None => {none_val} }}")
    }

    fn emit_unaryop(
        &self,
        op: UnaryOpKind,
        inner: &IrExpr,
        ty: IrType,
        ctx: &ExprCtx<'_>,
    ) -> String {
        match op {
            UnaryOpKind::Not => {
                let v = self.emit_truthy_expr(inner, ctx);
                format!("!({v})")
            }
            UnaryOpKind::Neg => {
                let v = self.emit_expr_owned(inner, Some(ty), ctx);
                if matches!(ty, IrType::I32 | IrType::I64) {
                    format!("({v}).wrapping_neg()")
                } else {
                    format!("-({v})")
                }
            }
            UnaryOpKind::BitNot => {
                let int_ty = if ty == IrType::I64 {
                    IrType::I64
                } else {
                    IrType::I32
                };
                let v = self.emit_expr_owned(inner, Some(int_ty), ctx);
                format!("!({v})")
            }
            UnaryOpKind::Trunc => {
                let v = self.emit_expr_owned(inner, Some(IrType::F64), ctx);
                let target = self.rust_type(ty);
                format!("(({v}).trunc() as {target})")
            }
        }
    }

    fn emit_truthy_expr(&self, expr: &IrExpr, ctx: &ExprCtx<'_>) -> String {
        if matches!(expr, IrExpr::ConstNull) {
            return "false".to_owned();
        }
        let ty = self.infer_expr_type(expr, ctx);
        match ty {
            Some(IrType::Bool) => self.emit_expr_owned(expr, Some(IrType::Bool), ctx),
            Some(IrType::I32 | IrType::I64 | IrType::Timestamp) => {
                format!("({} != 0)", self.emit_expr_owned(expr, ty, ctx))
            }
            Some(IrType::F64) => {
                let v = self.emit_expr_owned(expr, Some(IrType::F64), ctx);
                format!("{{ let __v = {v}; __v != 0.0 && !__v.is_nan() }}")
            }
            Some(IrType::Utf8Str | IrType::TrustedHtml) => {
                format!("!({}).is_empty()", self.emit_expr_str_ref(expr, ctx))
            }
            Some(IrType::Option(inner_id)) => {
                let raw_ref = self.emit_expr_ref(expr, ctx);
                let eref = strip_outer_parens(&raw_ref);
                match self.ir.resolve_type(inner_id) {
                    Some(IrType::Bool) => format!("matches!({eref}, Some(true))"),
                    Some(IrType::I32 | IrType::I64 | IrType::Timestamp) => {
                        format!("matches!({eref}, Some(__v) if *__v != 0)")
                    }
                    Some(IrType::F64) => {
                        format!("matches!({eref}, Some(__v) if *__v != 0.0 && !__v.is_nan())")
                    }
                    Some(IrType::Utf8Str | IrType::TrustedHtml) => {
                        format!("matches!({eref}, Some(__v) if !__v.as_str().is_empty())")
                    }
                    _ => format!("({eref}).is_some()"),
                }
            }
            _ => "true".to_owned(),
        }
    }

    fn emit_optional_field(
        &self,
        base: &IrExpr,
        field_idx: u16,
        ty: IrType,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let base_ty = self.infer_expr_type(base, ctx);
        let (is_opt_base, struct_id) = match base_ty {
            Some(IrType::Option(inner_id)) => match self.ir.resolve_type(inner_id) {
                Some(IrType::Struct(sid)) => (true, Some(sid)),
                _ => (true, None),
            },
            Some(IrType::Struct(sid)) => (false, Some(sid)),
            _ => (false, None),
        };
        let Some(sid) = struct_id else {
            return "None".to_owned();
        };
        let Some(schema) = self.structs_by_id.get(&sid) else {
            return "None".to_owned();
        };
        let Some(field) = schema.fields.get(usize::from(field_idx)) else {
            return "None".to_owned();
        };
        let fname = self
            .names
            .struct_fields
            .get(&sid)
            .and_then(|names| names.get(usize::from(field_idx)))
            .map_or(field.name.as_str(), String::as_str);
        let boxed = self
            .cyclic_struct_set
            .contains(&(sid, usize::from(field_idx)));
        let base_ref = self.emit_expr_ref(base, ctx);
        if is_opt_base {
            let member = emit_field_owned_access("__b", fname, field.ty, boxed);
            if matches!(field.ty, IrType::Option(_)) {
                format!("({base_ref}).as_ref().and_then(|__b| {member})")
            } else {
                format!("({base_ref}).as_ref().map(|__b| {member})")
            }
        } else {
            let access = emit_field_owned_access(&base_ref, fname, field.ty, boxed);
            if matches!(ty, IrType::Option(_)) && !matches!(field.ty, IrType::Option(_)) {
                format!("Some({access})")
            } else {
                access
            }
        }
    }

    fn emit_index(
        &self,
        base: &IrExpr,
        index: &IrExpr,
        ty: IrType,
        optional: bool,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let base_ty = self.infer_expr_type(base, ctx);
        let (is_opt_base, inner_base_ty) = match base_ty {
            Some(IrType::Option(inner_id)) => (true, self.ir.resolve_type(inner_id)),
            other => (optional && other.is_none(), other),
        };
        let base_ref = self.emit_expr_ref(base, ctx);
        match inner_base_ty {
            Some(IrType::Tuple(tid)) => {
                let const_idx = match index {
                    IrExpr::ConstI32(i) if *i >= 0 => Some(*i as usize),
                    IrExpr::ConstI64(i) if *i >= 0 => Some(*i as usize),
                    IrExpr::ConstF64(f) if *f >= 0.0 && f.fract() == 0.0 => Some(*f as usize),
                    _ => None,
                };
                if let Some(i) = const_idx {
                    let elem_ty = self
                        .ir
                        .resolve_tuple(tid)
                        .and_then(|schema| schema.elements.get(i))
                        .and_then(|&eid| self.ir.resolve_type(eid));
                    if is_opt_base {
                        let elem_is_opt = matches!(elem_ty, Some(IrType::Option(_)));
                        let elem_expr = if elem_ty.is_some_and(is_copy_type) {
                            format!("__t.{i}")
                        } else {
                            format!("__t.{i}.clone()")
                        };
                        return if elem_is_opt {
                            format!("({base_ref}).as_ref().and_then(|__t| {elem_expr})")
                        } else {
                            format!("({base_ref}).as_ref().map(|__t| {elem_expr})")
                        };
                    }
                    return if is_copy_type(ty) {
                        format!("({base_ref}).{i}")
                    } else {
                        format!("({base_ref}).{i}.clone()")
                    };
                }
                "None".to_owned()
            }
            Some(IrType::Map(k_id, _)) => {
                let k_ty = self.ir.resolve_type(k_id);
                let k_code = self.emit_expr_owned(index, k_ty, ctx);
                if is_opt_base {
                    format!("({base_ref}).as_ref().and_then(|__m| __m.get(&({k_code})).cloned())")
                } else {
                    format!("({base_ref}).get(&({k_code})).cloned()")
                }
            }
            Some(IrType::Utf8Str | IrType::TrustedHtml) => {
                let idx_code = self.emit_expr_owned(index, Some(IrType::I32), ctx);
                if is_opt_base {
                    format!(
                        "{{ let __i = {idx_code}; if __i < 0 {{ None }} else {{ ({base_ref}).as_ref().and_then(|__s| __s.as_str().chars().nth(__i as usize).map(|__c| __c.to_string())) }} }}"
                    )
                } else {
                    let sref = self.emit_expr_str_ref(base, ctx);
                    format!(
                        "{{ let __i = {idx_code}; if __i < 0 {{ None }} else {{ ({sref}).chars().nth(__i as usize).map(|__c| __c.to_string()) }} }}"
                    )
                }
            }
            _ => {
                let idx_code = self.emit_expr_owned(index, Some(IrType::I32), ctx);
                if is_opt_base {
                    format!(
                        "{{ let __i = {idx_code}; if __i < 0 {{ None }} else {{ ({base_ref}).as_ref().and_then(|__v| __v.get(__i as usize).cloned()) }} }}"
                    )
                } else {
                    format!(
                        "{{ let __i = {idx_code}; if __i < 0 {{ None }} else {{ ({base_ref}).get(__i as usize).cloned() }} }}"
                    )
                }
            }
        }
    }

    fn emit_builtin(
        &self,
        op: BuiltinOp,
        args: &[IrExpr],
        ret_ty: IrType,
        ctx: &ExprCtx<'_>,
    ) -> String {
        let sref = |i: usize| -> String {
            args.get(i)
                .map_or_else(|| "\"\"".to_owned(), |a| self.emit_expr_str_ref(a, ctx))
        };
        let opt_i32_arg = |i: usize| -> String {
            args.get(i).map_or_else(
                || "None".to_owned(),
                |a| format!("Some({})", self.emit_expr_owned(a, Some(IrType::I32), ctx)),
            )
        };
        match op {
            BuiltinOp::StrTrim => format!("String::from(({}).trim())", sref(0)),
            BuiltinOp::StrTrimStart => format!("String::from(({}).trim_start())", sref(0)),
            BuiltinOp::StrTrimEnd => format!("String::from(({}).trim_end())", sref(0)),
            BuiltinOp::StrToLowerCase => format!("({}).to_lowercase()", sref(0)),
            BuiltinOp::StrToUpperCase => format!("({}).to_uppercase()", sref(0)),
            BuiltinOp::StrIncludes => format!("({}).contains({})", sref(0), sref(1)),
            BuiltinOp::StrStartsWith => format!("({}).starts_with({})", sref(0), sref(1)),
            BuiltinOp::StrEndsWith => format!("({}).ends_with({})", sref(0), sref(1)),
            BuiltinOp::StrReplace => {
                format!("({}).replacen({}, {}, 1)", sref(0), sref(1), sref(2))
            }
            BuiltinOp::StrSplit => {
                let s = sref(0);
                let sep = sref(1);
                format!(
                    "{{ let __s = {s}; let __sep = {sep}; if __sep.is_empty() {{ __s.chars().map(|__c| __c.to_string()).collect::<Vec<String>>() }} else {{ __s.split(__sep).map(String::from).collect::<Vec<String>>() }} }}"
                )
            }
            BuiltinOp::StrSlice => {
                let s = sref(0);
                let start = args.get(1).map_or_else(
                    || "0_i32".to_owned(),
                    |a| self.emit_expr_owned(a, Some(IrType::I32), ctx),
                );
                let end = opt_i32_arg(2);
                format!("kelva::ssr::js_str_slice({s}, {start}, {end})")
            }
            BuiltinOp::EncodeUriComponent => {
                format!("kelva::ssr::encode_uri_component({})", sref(0))
            }
            BuiltinOp::ArrJoin => {
                let arr = args.first().map_or_else(
                    || "&Vec::<String>::new()".to_owned(),
                    |a| self.emit_expr_ref(a, ctx),
                );
                let sep = if args.len() > 1 {
                    sref(1)
                } else {
                    "\",\"".to_owned()
                };
                let elem_ty = args.first().and_then(|a| {
                    if let Some(IrType::List(tid) | IrType::Set(tid)) = self.infer_expr_type(a, ctx)
                    {
                        self.ir.resolve_type(tid)
                    } else {
                        None
                    }
                });
                match elem_ty {
                    Some(IrType::Utf8Str) => format!("({arr}).join({sep})"),
                    Some(IrType::TrustedHtml) => format!(
                        "{{ let __sep = {sep}; let mut __out = String::new(); for (__i, __x) in ({arr}).iter().enumerate() {{ if __i > 0 {{ __out.push_str(__sep); }} __out.push_str(__x.as_str()); }} __out }}"
                    ),
                    Some(IrType::Option(inner_id)) => {
                        let inner_write = match self.ir.resolve_type(inner_id) {
                            Some(IrType::Utf8Str | IrType::TrustedHtml) => {
                                "__out.push_str(__v.as_str());"
                            }
                            _ => "{ use std::fmt::Write as _; let _ = write!(__out, \"{__v}\"); }",
                        };
                        format!(
                            "{{ let __sep = {sep}; let mut __out = String::new(); for (__i, __x) in ({arr}).iter().enumerate() {{ if __i > 0 {{ __out.push_str(__sep); }} if let Some(__v) = __x {{ {inner_write} }} }} __out }}"
                        )
                    }
                    _ => format!(
                        "{{ use std::fmt::Write as _; let __sep = {sep}; let mut __out = String::new(); for (__i, __x) in ({arr}).iter().enumerate() {{ if __i > 0 {{ __out.push_str(__sep); }} let _ = write!(__out, \"{{__x}}\"); }} __out }}"
                    ),
                }
            }
            BuiltinOp::ArrIncludes => {
                let arr = args.first().map_or_else(
                    || "&Vec::<String>::new()".to_owned(),
                    |a| self.emit_expr_ref(a, ctx),
                );
                let elem_ty = args.first().and_then(|a| {
                    if let Some(IrType::List(tid) | IrType::Set(tid)) = self.infer_expr_type(a, ctx)
                    {
                        self.ir.resolve_type(tid)
                    } else {
                        None
                    }
                });
                let needle = args.get(1).map_or_else(
                    || "Default::default()".to_owned(),
                    |a| self.emit_expr_owned(a, elem_ty, ctx),
                );
                format!("({arr}).contains(&({needle}))")
            }
            BuiltinOp::ArrSlice => {
                let arr = args.first().map_or_else(
                    || "&Vec::<String>::new()".to_owned(),
                    |a| self.emit_expr_ref(a, ctx),
                );
                let start = args.get(1).map_or_else(
                    || "0_i32".to_owned(),
                    |a| self.emit_expr_owned(a, Some(IrType::I32), ctx),
                );
                let end = opt_i32_arg(2);
                format!("kelva::ssr::js_arr_slice(({arr}).as_slice(), {start}, {end})")
            }
            BuiltinOp::ArrAt => {
                let arr = args.first().map_or_else(
                    || "&Vec::<String>::new()".to_owned(),
                    |a| self.emit_expr_ref(a, ctx),
                );
                let idx = args.get(1).map_or_else(
                    || "0_i32".to_owned(),
                    |a| self.emit_expr_owned(a, Some(IrType::I32), ctx),
                );
                format!("kelva::ssr::js_arr_at(({arr}).as_slice(), {idx})")
            }
            BuiltinOp::MathFloor | BuiltinOp::MathCeil | BuiltinOp::MathAbs => {
                let v = args.first().map_or_else(
                    || "0.0_f64".to_owned(),
                    |a| self.emit_expr_owned(a, Some(IrType::F64), ctx),
                );
                let m = match op {
                    BuiltinOp::MathFloor => "floor",
                    BuiltinOp::MathCeil => "ceil",
                    BuiltinOp::MathAbs => "abs",
                    _ => unreachable!(),
                };
                format!("({v}).{m}()")
            }
            BuiltinOp::MathRound => {
                let v = args.first().map_or_else(
                    || "0.0_f64".to_owned(),
                    |a| self.emit_expr_owned(a, Some(IrType::F64), ctx),
                );
                format!("(({v}) + 0.5_f64).floor()")
            }
            BuiltinOp::MathMin | BuiltinOp::MathMax => {
                let init = if op == BuiltinOp::MathMin {
                    "f64::INFINITY"
                } else {
                    "f64::NEG_INFINITY"
                };
                let m = if op == BuiltinOp::MathMin {
                    "min"
                } else {
                    "max"
                };
                let mut code = format!("{{ let mut __acc: f64 = {init}; ");
                for a in args {
                    let v = self.emit_expr_owned(a, Some(IrType::F64), ctx);
                    let _ = write!(code, "__acc = __acc.{m}({v}); ");
                }
                code.push_str("__acc }");
                code
            }
            BuiltinOp::ToNumber => {
                let Some(a) = args.first() else {
                    return "0.0_f64".to_owned();
                };
                match self.infer_expr_type(a, ctx) {
                    Some(IrType::F64 | IrType::I32 | IrType::I64 | IrType::Timestamp) => {
                        let v = self.emit_expr_owned(a, Some(IrType::F64), ctx);
                        format!("(({v}) as f64)")
                    }
                    Some(IrType::Bool) => {
                        let v = self.emit_expr_owned(a, Some(IrType::Bool), ctx);
                        format!("(if {v} {{ 1.0_f64 }} else {{ 0.0_f64 }})")
                    }
                    _ => format!(
                        "kelva::ssr::js_to_number({})",
                        self.emit_expr_str_ref(a, ctx)
                    ),
                }
            }
            BuiltinOp::ToString => {
                let _ = ret_ty;
                format!("String::from({})", sref(0))
            }
            BuiltinOp::ToBoolean => args
                .first()
                .map_or_else(|| "false".to_owned(), |a| self.emit_truthy_expr(a, ctx)),
        }
    }
}

fn emit_field_owned_access(base_ref: &str, fname: &str, ty: IrType, boxed: bool) -> String {
    if boxed {
        if matches!(ty, IrType::Option(_)) {
            format!("({base_ref}).{fname}.as_deref().cloned()")
        } else if is_copy_type(ty) {
            format!("*({base_ref}).{fname}")
        } else {
            format!("(*({base_ref}).{fname}).clone()")
        }
    } else if is_copy_type(ty) {
        format!("({base_ref}).{fname}")
    } else {
        format!("({base_ref}).{fname}.clone()")
    }
}

fn truthy_var_check(var: &str, ty: Option<IrType>) -> String {
    match ty {
        Some(IrType::Bool) => var.to_owned(),
        Some(IrType::I32 | IrType::I64 | IrType::Timestamp) => format!("{var} != 0"),
        Some(IrType::F64) => format!("{var} != 0.0 && !{var}.is_nan()"),
        Some(IrType::Utf8Str | IrType::TrustedHtml) => format!("!{var}.as_str().is_empty()"),
        Some(IrType::Option(_)) => format!("{var}.is_some()"),
        _ => "true".to_owned(),
    }
}

const fn typeof_tag_for_type(ty: Option<IrType>) -> &'static str {
    match ty {
        None => "undefined",
        Some(IrType::Bool) => "boolean",
        Some(IrType::I32 | IrType::F64) => "number",
        Some(IrType::I64) => "bigint",
        Some(IrType::Utf8Str | IrType::TrustedHtml) => "string",
        Some(_) => "object",
    }
}

pub(crate) const fn is_copy_type(ty: IrType) -> bool {
    matches!(
        ty,
        IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::F64
            | IrType::Timestamp
            | IrType::ServerHandle { .. }
    )
}

const fn common_numeric_type(a: Option<IrType>, b: Option<IrType>) -> Option<IrType> {
    match (a, b) {
        (Some(IrType::F64), _) | (_, Some(IrType::F64)) => Some(IrType::F64),
        (Some(IrType::I64), _) | (_, Some(IrType::I64)) => Some(IrType::I64),
        (Some(IrType::I32), _) | (_, Some(IrType::I32)) => Some(IrType::I32),
        (Some(x), _) => Some(x),
        (None, y) => y,
    }
}

fn format_f64_literal(v: f64) -> String {
    if v.is_nan() {
        return "f64::NAN".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "f64::NEG_INFINITY".to_owned()
        } else {
            "f64::INFINITY".to_owned()
        };
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        format!("{s}_f64")
    } else {
        format!("{s}.0_f64")
    }
}

pub(crate) fn strip_outer_parens(mut expr: &str) -> &str {
    loop {
        let bytes = expr.as_bytes();
        if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
            return expr;
        }
        let mut depth = 0usize;
        let mut in_str = false;
        let mut escaped = false;
        let mut wraps_whole = true;
        for (idx, &b) in bytes.iter().enumerate() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && idx + 1 < bytes.len() {
                        wraps_whole = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_whole && depth == 0 {
            expr = &expr[1..bytes.len() - 1];
        } else {
            return expr;
        }
    }
}
