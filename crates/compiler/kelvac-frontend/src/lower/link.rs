use std::collections::{BTreeMap, BTreeSet};

use oxc_ast::ast::{
    Expression, JSXAttribute, JSXAttributeItem, JSXAttributeValue, JSXElement, ObjectExpression,
    ObjectPropertyKind,
};
use oxc_span::GetSpan;

use kelvac_ir::wire::{ATTR_ACTIVE_CLASS, ATTR_EXACT, ATTR_LINK, ATTR_PREFETCH, ATTR_REPLACE};
use kelvac_ir::{AttrBindKind, BuiltinOp, IrExpr, IrType, ScopeSlotId, SigSlotId, SsrInstr};

use crate::diag::FrontendDiagnostic;
use crate::schema::property_key_name;

use super::jsx::{HtmlElementExtra, JsxLowerCtx, PreparedAttr, jsx_attr_name};
use super::{LoweredExpr, coalesce_str_parts, unwrap_ts_wrappers};

fn encode_dynamic_uri_component(expr: IrExpr) -> IrExpr {
    match expr {
        IrExpr::ConstStr(s) => IrExpr::ConstStr(percent_encode_component(&s)),
        other => IrExpr::CallBuiltin {
            op: BuiltinOp::EncodeUriComponent,
            args: vec![other],
            ret_ty: IrType::Utf8Str,
        },
    }
}

impl<'a> JsxLowerCtx<'a, '_, '_> {
    pub(super) fn lower_link_element(
        &mut self,
        el: &'a JSXElement<'a>,
        current_scope: ScopeSlotId,
        is_root: bool,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut to_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut href_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut params_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut search_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut prefetch_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut active_class_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut exact_attr: Option<&'a JSXAttribute<'a>> = None;
        let mut replace_attr: Option<&'a JSXAttribute<'a>> = None;

        for attr in &el.opening_element.attributes {
            let JSXAttributeItem::Attribute(a) = attr else {
                continue;
            };
            match jsx_attr_name(&a.name).as_str() {
                "to" => to_attr = Some(a),
                "href" => href_attr = Some(a),
                "params" => params_attr = Some(a),
                "search" => search_attr = Some(a),
                "prefetch" => prefetch_attr = Some(a),
                "activeClass" => active_class_attr = Some(a),
                "exact" => exact_attr = Some(a),
                "replace" => replace_attr = Some(a),
                _ => {}
            }
        }

        let mut link_attrs: Vec<PreparedAttr> = Vec::new();
        let mut link_needs_node_id = false;

        let target_attr = to_attr.or(href_attr);
        let mut href_parts: Option<(Vec<IrExpr>, BTreeSet<SigSlotId>)> = None;

        if let Some(target) = target_attr {
            if let Some(p_attr) = params_attr {
                let mut param_vals: BTreeMap<String, (IrExpr, IrType, BTreeSet<SigSlotId>)> =
                    BTreeMap::new();
                let mut params_ok = true;
                if let Some(obj) = extract_attr_object_expr(p_attr) {
                    for prop in &obj.properties {
                        match prop {
                            ObjectPropertyKind::ObjectProperty(p) => {
                                if let Some(key) = property_key_name(&p.key) {
                                    if let Some(lowered) =
                                        self.expr_ctx.lower_expr(&p.value, diagnostics)
                                    {
                                        param_vals.insert(
                                            key,
                                            (lowered.expr, lowered.ty, lowered.reactive_signals),
                                        );
                                    }
                                } else {
                                    diagnostics.push(FrontendDiagnostic::from_span(
                                        self.expr_ctx.src,
                                        p.span,
                                        "E0303",
                                        "`<Link params={...}>` keys must be static identifiers or string literals",
                                    ));
                                    params_ok = false;
                                }
                            }
                            other => {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.expr_ctx.src,
                                    other.span(),
                                    "E0303",
                                    "`<Link params={...}>` does not support spread or computed properties",
                                ));
                                params_ok = false;
                            }
                        }
                    }
                } else if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &p_attr.value
                    && let Some(e) = ec.expression.as_expression()
                {
                    if let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics) {
                        if let IrType::Struct(sid) = lowered.ty
                            && let Some(schema) = self.ctx.schemas.get_struct(sid)
                        {
                            let fields: Vec<(String, IrType)> = schema
                                .fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty))
                                .collect();
                            let base_ref =
                                if matches!(lowered.expr, IrExpr::Props | IrExpr::Local(_)) {
                                    lowered.expr
                                } else {
                                    let tmp = self.expr_ctx.alloc_local(lowered.ty);
                                    out.push(SsrInstr::Let {
                                        dst: tmp,
                                        ty: lowered.ty,
                                        expr: lowered.expr,
                                    });
                                    IrExpr::Local(tmp)
                                };
                            for (f_idx, (fname, fty)) in fields.into_iter().enumerate() {
                                param_vals.insert(
                                    fname,
                                    (
                                        IrExpr::Field {
                                            base: Box::new(base_ref.clone()),
                                            field_idx: f_idx as u16,
                                            ty: fty,
                                        },
                                        fty,
                                        lowered.reactive_signals.clone(),
                                    ),
                                );
                            }
                        } else {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.expr_ctx.src,
                                p_attr.span,
                                "E0303",
                                "`<Link params={...}>` requires an object literal or typed struct value",
                            ));
                            params_ok = false;
                        }
                    } else {
                        params_ok = false;
                    }
                } else {
                    diagnostics.push(FrontendDiagnostic::from_span(
                        self.expr_ctx.src,
                        p_attr.span,
                        "E0303",
                        "`<Link params={...}>` requires an object literal or typed struct value",
                    ));
                    params_ok = false;
                }

                if params_ok {
                    let static_pattern = target
                        .value
                        .as_ref()
                        .and_then(extract_static_string_attr_value);
                    if let Some(pattern) = static_pattern {
                        let mut parts: Vec<IrExpr> = Vec::new();
                        let mut reactive_signals = BTreeSet::new();
                        for (seg_idx, seg) in pattern.split('/').enumerate() {
                            if seg_idx > 0 {
                                parts.push(IrExpr::ConstStr("/".to_owned()));
                            }
                            if let Some((param_name, is_catch_all)) = parse_route_param_segment(seg)
                            {
                                if let Some((expr, _, sigs)) = param_vals.get(param_name) {
                                    reactive_signals.extend(sigs.iter().copied());
                                    let encoded = match expr {
                                        IrExpr::ConstStr(s) => IrExpr::ConstStr(if is_catch_all {
                                            percent_encode_catch_all(s)
                                        } else {
                                            percent_encode_component(s)
                                        }),
                                        other if is_catch_all => other.clone(),
                                        other => encode_dynamic_uri_component(other.clone()),
                                    };
                                    parts.push(encoded);
                                } else {
                                    diagnostics.push(
                                        FrontendDiagnostic::from_span(
                                            self.expr_ctx.src,
                                            p_attr.span,
                                            "E0303",
                                            format!(
                                                "missing route parameter `{param_name}` in `<Link params={{...}}>`"
                                            ),
                                        )
                                        .with_help(format!("add `{param_name}: ...` to `params`")),
                                    );
                                }
                            } else if !seg.is_empty() {
                                parts.push(IrExpr::ConstStr(seg.to_owned()));
                            }
                        }
                        href_parts = Some((parts, reactive_signals));
                    } else if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &target.value
                        && let Some(e) = ec.expression.as_expression()
                        && let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics)
                    {
                        let mut acc = lowered.expr;
                        let mut reactive_signals = lowered.reactive_signals;
                        for (key, (val_expr, val_ty, sigs)) in param_vals {
                            reactive_signals.extend(sigs);
                            let val_ref = if matches!(
                                val_expr,
                                IrExpr::Props | IrExpr::Local(_) | IrExpr::ConstStr(_)
                            ) {
                                val_expr
                            } else {
                                let tmp = self.expr_ctx.alloc_local(val_ty);
                                out.push(SsrInstr::Let {
                                    dst: tmp,
                                    ty: val_ty,
                                    expr: val_expr,
                                });
                                IrExpr::Local(tmp)
                            };
                            let encoded_single = match encode_dynamic_uri_component(val_ref.clone())
                            {
                                e @ IrExpr::ConstStr(_) => e,
                                other => {
                                    let tmp = self.expr_ctx.alloc_local(IrType::Utf8Str);
                                    out.push(SsrInstr::Let {
                                        dst: tmp,
                                        ty: IrType::Utf8Str,
                                        expr: other,
                                    });
                                    IrExpr::Local(tmp)
                                }
                            };
                            acc = IrExpr::CallBuiltin {
                                op: BuiltinOp::StrReplace,
                                args: vec![
                                    acc,
                                    IrExpr::ConstStr(format!("[...{key}]")),
                                    val_ref.clone(),
                                ],
                                ret_ty: IrType::Utf8Str,
                            };
                            acc = IrExpr::CallBuiltin {
                                op: BuiltinOp::StrReplace,
                                args: vec![
                                    acc,
                                    IrExpr::ConstStr(format!("[{key}]")),
                                    encoded_single.clone(),
                                ],
                                ret_ty: IrType::Utf8Str,
                            };
                            acc = IrExpr::CallBuiltin {
                                op: BuiltinOp::StrReplace,
                                args: vec![acc, IrExpr::ConstStr(format!("*{key}")), val_ref],
                                ret_ty: IrType::Utf8Str,
                            };
                            acc = IrExpr::CallBuiltin {
                                op: BuiltinOp::StrReplace,
                                args: vec![
                                    acc,
                                    IrExpr::ConstStr(format!(":{key}")),
                                    encoded_single,
                                ],
                                ret_ty: IrType::Utf8Str,
                            };
                        }
                        href_parts = Some((vec![acc], reactive_signals));
                    }
                }
            } else if let Some(val) = &target.value {
                if let Some(static_str) = extract_static_string_attr_value(val) {
                    href_parts = Some((vec![IrExpr::ConstStr(static_str)], BTreeSet::new()));
                } else if let JSXAttributeValue::ExpressionContainer(ec) = val
                    && let Some(e) = ec.expression.as_expression()
                    && let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics)
                {
                    href_parts = Some((vec![lowered.expr], lowered.reactive_signals));
                }
            }
        } else {
            diagnostics.push(
                FrontendDiagnostic::from_span(
                    self.expr_ctx.src,
                    el.opening_element.span,
                    "E0303",
                    "`<Link>` requires a `to` or `href` prop",
                )
                .with_help("add `to=\"/...\"` to `<Link>`"),
            );
        }

        if let (Some((parts, reactive_signals)), Some(s_attr)) = (&mut href_parts, search_attr) {
            if let Some(obj) = extract_attr_object_expr(s_attr) {
                let mut has_query = parts
                    .iter()
                    .any(|p| matches!(p, IrExpr::ConstStr(s) if s.contains('?')));
                for prop in &obj.properties {
                    match prop {
                        ObjectPropertyKind::ObjectProperty(p) => {
                            let Some(key) = property_key_name(&p.key) else {
                                diagnostics.push(FrontendDiagnostic::from_span(
                                    self.expr_ctx.src,
                                    p.span,
                                    "E0303",
                                    "`<Link search={...}>` keys must be static identifiers or string literals",
                                ));
                                continue;
                            };
                            if let Some(lowered) = self.expr_ctx.lower_expr(&p.value, diagnostics) {
                                let sep = if has_query { '&' } else { '?' };
                                has_query = true;
                                let encoded_key = percent_encode_component(&key);
                                parts.push(IrExpr::ConstStr(format!("{sep}{encoded_key}=")));
                                reactive_signals.extend(lowered.reactive_signals);
                                parts.push(encode_dynamic_uri_component(lowered.expr));
                            }
                        }
                        other => {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                self.expr_ctx.src,
                                other.span(),
                                "E0303",
                                "`<Link search={...}>` does not support spread or computed properties",
                            ));
                        }
                    }
                }
            } else if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &s_attr.value
                && let Some(e) = ec.expression.as_expression()
            {
                if let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics) {
                    if let IrType::Struct(sid) = lowered.ty
                        && let Some(schema) = self.ctx.schemas.get_struct(sid)
                    {
                        let fields: Vec<(String, IrType)> = schema
                            .fields
                            .iter()
                            .map(|f| (f.name.clone(), f.ty))
                            .collect();
                        let base_ref = if matches!(lowered.expr, IrExpr::Props | IrExpr::Local(_)) {
                            lowered.expr
                        } else {
                            let tmp = self.expr_ctx.alloc_local(lowered.ty);
                            out.push(SsrInstr::Let {
                                dst: tmp,
                                ty: lowered.ty,
                                expr: lowered.expr,
                            });
                            IrExpr::Local(tmp)
                        };
                        let mut has_query = parts
                            .iter()
                            .any(|p| matches!(p, IrExpr::ConstStr(s) if s.contains('?')));
                        for (f_idx, (key, fty)) in fields.into_iter().enumerate() {
                            let sep = if has_query { '&' } else { '?' };
                            has_query = true;
                            let encoded_key = percent_encode_component(&key);
                            parts.push(IrExpr::ConstStr(format!("{sep}{encoded_key}=")));
                            reactive_signals.extend(lowered.reactive_signals.iter().copied());
                            parts.push(encode_dynamic_uri_component(IrExpr::Field {
                                base: Box::new(base_ref.clone()),
                                field_idx: f_idx as u16,
                                ty: fty,
                            }));
                        }
                    } else {
                        diagnostics.push(
                            FrontendDiagnostic::from_span(
                                self.expr_ctx.src,
                                s_attr.span,
                                "E0303",
                                "`<Link search={...}>` requires an inline object literal or typed struct value",
                            )
                            .with_help("pass an object literal such as `search={{ tab: \"all\" }}`"),
                        );
                    }
                }
            } else {
                diagnostics.push(
                    FrontendDiagnostic::from_span(
                        self.expr_ctx.src,
                        s_attr.span,
                        "E0303",
                        "`<Link search={...}>` requires an inline object literal or typed struct value",
                    )
                    .with_help("pass an object literal such as `search={{ tab: \"all\" }}`"),
                );
            }
        }

        if let Some((raw_parts, reactive_signals)) = href_parts {
            let mut coalesced = coalesce_str_parts(raw_parts);
            if coalesced.len() == 1
                && reactive_signals.is_empty()
                && let Some(IrExpr::ConstStr(s)) = coalesced.first()
            {
                link_attrs.push(PreparedAttr::Static {
                    name: "href".to_owned(),
                    value: Some(s.clone()),
                });
            } else if !coalesced.is_empty() {
                if !reactive_signals.is_empty() {
                    link_needs_node_id = true;
                }
                let expr = if coalesced.len() == 1 {
                    coalesced.pop().unwrap_or(IrExpr::ConstStr(String::new()))
                } else {
                    IrExpr::StrConcat(coalesced)
                };
                link_attrs.push(PreparedAttr::Dynamic {
                    name: "href".to_owned(),
                    val: LoweredExpr::with_reactive(expr, IrType::Utf8Str, reactive_signals),
                    kind: AttrBindKind::Attr,
                });
            }
        }

        link_attrs.push(PreparedAttr::Static {
            name: ATTR_LINK.to_owned(),
            value: Some("1".to_owned()),
        });

        if let Some(p_attr) = prefetch_attr {
            if let Some(val) = &p_attr.value {
                if let Some(static_prefetch) = extract_static_string_attr_value(val) {
                    if !matches!(static_prefetch.as_str(), "hover" | "visible" | "none") {
                        diagnostics.push(
                            FrontendDiagnostic::from_span(
                                self.expr_ctx.src,
                                p_attr.span,
                                "E0303",
                                format!("invalid `<Link prefetch=\"{static_prefetch}\">` value"),
                            )
                            .with_help(
                                "valid `prefetch` values are \"hover\", \"visible\", or \"none\"",
                            ),
                        );
                    }
                    link_attrs.push(PreparedAttr::Static {
                        name: ATTR_PREFETCH.to_owned(),
                        value: Some(static_prefetch),
                    });
                } else if let JSXAttributeValue::ExpressionContainer(ec) = val
                    && let Some(e) = ec.expression.as_expression()
                    && let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics)
                {
                    if !lowered.reactive_signals.is_empty() {
                        link_needs_node_id = true;
                    }
                    link_attrs.push(PreparedAttr::Dynamic {
                        name: ATTR_PREFETCH.to_owned(),
                        val: lowered,
                        kind: AttrBindKind::Attr,
                    });
                }
            }
        } else {
            link_attrs.push(PreparedAttr::Static {
                name: ATTR_PREFETCH.to_owned(),
                value: Some("hover".to_owned()),
            });
        }

        if let Some(ac_attr) = active_class_attr
            && let Some(val) = &ac_attr.value
        {
            if let Some(static_ac) = extract_static_string_attr_value(val) {
                link_attrs.push(PreparedAttr::Static {
                    name: ATTR_ACTIVE_CLASS.to_owned(),
                    value: Some(static_ac),
                });
            } else if let JSXAttributeValue::ExpressionContainer(ec) = val
                && let Some(e) = ec.expression.as_expression()
                && let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics)
            {
                if !lowered.reactive_signals.is_empty() {
                    link_needs_node_id = true;
                }
                link_attrs.push(PreparedAttr::Dynamic {
                    name: ATTR_ACTIVE_CLASS.to_owned(),
                    val: lowered,
                    kind: AttrBindKind::Attr,
                });
            }
        }

        if let Some(ex_attr) = exact_attr {
            self.lower_link_bool_attr(
                ex_attr,
                ATTR_EXACT,
                &mut link_attrs,
                &mut link_needs_node_id,
                diagnostics,
            );
        }

        if let Some(rep_attr) = replace_attr {
            self.lower_link_bool_attr(
                rep_attr,
                ATTR_REPLACE,
                &mut link_attrs,
                &mut link_needs_node_id,
                diagnostics,
            );
        }

        self.lower_html_element(
            "a",
            el,
            HtmlElementExtra {
                initial_attrs: link_attrs,
                initial_needs_node_id: link_needs_node_id,
                skip_link_props: true,
                is_root,
                dynamic_tag: None,
            },
            current_scope,
            out,
            diagnostics,
        );
    }

    fn lower_link_bool_attr(
        &mut self,
        attr: &JSXAttribute<'a>,
        data_attr_name: &str,
        link_attrs: &mut Vec<PreparedAttr>,
        link_needs_node_id: &mut bool,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        match &attr.value {
            None => {
                link_attrs.push(PreparedAttr::Static {
                    name: data_attr_name.to_owned(),
                    value: Some("1".to_owned()),
                });
            }
            Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                if let Some(e) = ec.expression.as_expression() {
                    match unwrap_ts_wrappers(e) {
                        Expression::BooleanLiteral(b) if b.value => {
                            link_attrs.push(PreparedAttr::Static {
                                name: data_attr_name.to_owned(),
                                value: Some("1".to_owned()),
                            });
                        }
                        Expression::BooleanLiteral(_) => {}
                        other => {
                            if let Some(mut lowered) = self.expr_ctx.lower_expr(other, diagnostics)
                            {
                                if lowered.ty != IrType::Bool {
                                    lowered.expr = IrExpr::ToBool(Box::new(lowered.expr));
                                    lowered.ty = IrType::Bool;
                                    lowered.signal = None;
                                }
                                if !lowered.reactive_signals.is_empty() {
                                    *link_needs_node_id = true;
                                }
                                link_attrs.push(PreparedAttr::Dynamic {
                                    name: data_attr_name.to_owned(),
                                    val: lowered,
                                    kind: AttrBindKind::BoolAttr,
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_attr_object_expr<'a>(attr: &'a JSXAttribute<'a>) -> Option<&'a ObjectExpression<'a>> {
    let JSXAttributeValue::ExpressionContainer(ec) = attr.value.as_ref()? else {
        return None;
    };
    let expr = ec.expression.as_expression()?;
    match unwrap_ts_wrappers(expr) {
        Expression::ObjectExpression(obj) => Some(obj),
        _ => None,
    }
}

pub(super) fn extract_static_string_attr_value(val: &JSXAttributeValue<'_>) -> Option<String> {
    match val {
        JSXAttributeValue::StringLiteral(s) => Some(s.value.as_str().unwrap_or("").to_owned()),
        JSXAttributeValue::ExpressionContainer(ec) => {
            let e = ec.expression.as_expression()?;
            match unwrap_ts_wrappers(e) {
                Expression::StringLiteral(s) => Some(s.value.as_str().unwrap_or("").to_owned()),
                Expression::TemplateLiteral(tpl) if tpl.expressions.is_empty() => {
                    let mut out = String::new();
                    for quasi in &tpl.quasis {
                        let text = match quasi.value.cooked {
                            Some(c) => c.as_str().unwrap_or(quasi.value.raw.as_str()),
                            None => quasi.value.raw.as_str(),
                        };
                        out.push_str(text);
                    }
                    Some(out)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_route_param_segment(segment: &str) -> Option<(&str, bool)> {
    if let Some(inner) = segment
        .strip_prefix("[...")
        .and_then(|s| s.strip_suffix(']'))
        && !inner.is_empty()
    {
        return Some((inner, true));
    }
    if let Some(inner) = segment.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && !inner.is_empty()
        && !inner.starts_with("...")
    {
        return Some((inner, false));
    }
    if let Some(inner) = segment.strip_prefix(':')
        && !inner.is_empty()
    {
        return Some((inner, false));
    }
    if let Some(inner) = segment.strip_prefix('*')
        && !inner.is_empty()
    {
        return Some((inner, true));
    }
    None
}

fn percent_encode_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}

fn percent_encode_catch_all(input: &str) -> String {
    input
        .split('/')
        .map(percent_encode_component)
        .collect::<Vec<_>>()
        .join("/")
}
