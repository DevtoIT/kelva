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

type LinkKvEntries = Vec<(String, IrExpr, IrType, BTreeSet<SigSlotId>)>;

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
    fn extract_link_kv_attr(
        &mut self,
        attr: &'a JSXAttribute<'a>,
        attr_name: &str,
        bad_type_msg: &str,
        bad_type_help: Option<&str>,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LinkKvEntries> {
        let mut entries = Vec::new();
        let mut ok = true;
        if let Some(obj) = extract_attr_object_expr(attr) {
            for prop in &obj.properties {
                match prop {
                    ObjectPropertyKind::ObjectProperty(p) => {
                        let Some(key) = property_key_name(&p.key) else {
                            self.expr_ctx.push_err(
                                diagnostics,
                                p.span,
                                "E0303",
                                format!("`<Link {attr_name}={{...}}>` keys must be static identifiers or string literals"),
                            );
                            ok = false;
                            continue;
                        };
                        if let Some(lowered) = self.expr_ctx.lower_expr(&p.value, diagnostics) {
                            entries.push((key, lowered.expr, lowered.ty, lowered.reactive_signals));
                        }
                    }
                    other => {
                        self.expr_ctx.push_err(
                            diagnostics,
                            other.span(),
                            "E0303",
                            format!("`<Link {attr_name}={{...}}>` does not support spread or computed properties"),
                        );
                        ok = false;
                    }
                }
            }
            return ok.then_some(entries);
        }
        if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &attr.value
            && let Some(e) = ec.expression.as_expression()
        {
            let lowered = self.expr_ctx.lower_expr(e, diagnostics)?;
            if let Some(fields) = self.expr_ctx.struct_fields(lowered.ty) {
                let base_ref = self
                    .expr_ctx
                    .materialize_base(lowered.expr, lowered.ty, out);
                for (f_idx, (fname, fty)) in fields.into_iter().enumerate() {
                    entries.push((
                        fname,
                        IrExpr::Field {
                            base: Box::new(base_ref.clone()),
                            field_idx: f_idx as u16,
                            ty: fty,
                        },
                        fty,
                        lowered.reactive_signals.clone(),
                    ));
                }
                return Some(entries);
            }
        }
        if let Some(help) = bad_type_help {
            self.expr_ctx
                .push_err_help(diagnostics, attr.span, "E0303", bad_type_msg, help);
        } else {
            self.expr_ctx
                .push_err(diagnostics, attr.span, "E0303", bad_type_msg);
        }
        None
    }

    fn lower_link_string_attr(
        &mut self,
        attr: &'a JSXAttribute<'a>,
        data_attr_name: &str,
        validate: impl FnOnce(&str) -> Option<String>,
        link_attrs: &mut Vec<PreparedAttr>,
        link_needs_node_id: &mut bool,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let Some(val) = &attr.value else {
            return;
        };
        if let Some(static_val) = extract_static_string_attr_value(val) {
            if let Some(help) = validate(&static_val) {
                self.expr_ctx.push_err_help(
                    diagnostics,
                    attr.span,
                    "E0303",
                    format!(
                        "invalid `<Link {}=\"{static_val}\">` value",
                        jsx_attr_name(&attr.name)
                    ),
                    help,
                );
            }
            link_attrs.push(PreparedAttr::Static {
                name: data_attr_name.to_owned(),
                value: Some(static_val),
            });
        } else if let JSXAttributeValue::ExpressionContainer(ec) = val
            && let Some(e) = ec.expression.as_expression()
            && let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics)
        {
            if !lowered.reactive_signals.is_empty() {
                *link_needs_node_id = true;
            }
            link_attrs.push(PreparedAttr::Dynamic {
                name: data_attr_name.to_owned(),
                val: lowered,
                kind: AttrBindKind::Attr,
            });
        }
    }

    pub(super) fn lower_link_element(
        &mut self,
        el: &'a JSXElement<'a>,
        current_scope: ScopeSlotId,
        is_root: bool,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let (
            mut to_attr,
            mut href_attr,
            mut params_attr,
            mut search_attr,
            mut prefetch_attr,
            mut active_class_attr,
            mut exact_attr,
            mut replace_attr,
        ) = (None, None, None, None, None, None, None, None);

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
        let mut href_parts: Option<(Vec<IrExpr>, BTreeSet<SigSlotId>)> = None;

        if let Some(target) = to_attr.or(href_attr) {
            if let Some(p_attr) = params_attr {
                if let Some(entries) = self.extract_link_kv_attr(
                    p_attr,
                    "params",
                    "`<Link params={...}>` requires an object literal or typed struct value",
                    None,
                    out,
                    diagnostics,
                ) {
                    let param_vals: BTreeMap<String, (IrExpr, IrType, BTreeSet<SigSlotId>)> =
                        entries
                            .into_iter()
                            .map(|(k, e, t, s)| (k, (e, t, s)))
                            .collect();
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
                                    self.expr_ctx.push_err_help(
                                        diagnostics,
                                        p_attr.span,
                                        "E0303",
                                        format!("missing route parameter `{param_name}` in `<Link params={{...}}>`"),
                                        format!("add `{param_name}: ...` to `params`"),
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
                            let val_ref = if matches!(val_expr, IrExpr::ConstStr(_)) {
                                val_expr
                            } else {
                                self.expr_ctx.materialize_base(val_expr, val_ty, out)
                            };
                            let encoded_single = match encode_dynamic_uri_component(val_ref.clone())
                            {
                                e @ IrExpr::ConstStr(_) => e,
                                other => {
                                    self.expr_ctx.materialize_base(other, IrType::Utf8Str, out)
                                }
                            };
                            for (pat, repl) in [
                                (format!("[...{key}]"), val_ref.clone()),
                                (format!("[{key}]"), encoded_single.clone()),
                                (format!("*{key}"), val_ref),
                                (format!(":{key}"), encoded_single),
                            ] {
                                acc = IrExpr::CallBuiltin {
                                    op: BuiltinOp::StrReplace,
                                    args: vec![acc, IrExpr::ConstStr(pat), repl],
                                    ret_ty: IrType::Utf8Str,
                                };
                            }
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
            self.expr_ctx.push_err_help(
                diagnostics,
                el.opening_element.span,
                "E0303",
                "`<Link>` requires a `to` or `href` prop",
                "add `to=\"/...\"` to `<Link>`",
            );
        }

        if let (Some((parts, reactive_signals)), Some(s_attr)) = (&mut href_parts, search_attr)
            && let Some(entries) = self.extract_link_kv_attr(
                s_attr,
                "search",
                "`<Link search={...}>` requires an inline object literal or typed struct value",
                Some("pass an object literal such as `search={{ tab: \"all\" }}`"),
                out,
                diagnostics,
            )
        {
            let mut has_query = parts
                .iter()
                .any(|p| matches!(p, IrExpr::ConstStr(s) if s.contains('?')));
            for (key, expr, _, sigs) in entries {
                let sep = if has_query { '&' } else { '?' };
                has_query = true;
                let encoded_key = percent_encode_component(&key);
                parts.push(IrExpr::ConstStr(format!("{sep}{encoded_key}=")));
                reactive_signals.extend(sigs);
                parts.push(encode_dynamic_uri_component(expr));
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
            self.lower_link_string_attr(
                p_attr,
                ATTR_PREFETCH,
                |s| {
                    (!matches!(s, "hover" | "visible" | "none")).then(|| {
                        "valid `prefetch` values are \"hover\", \"visible\", or \"none\"".to_owned()
                    })
                },
                &mut link_attrs,
                &mut link_needs_node_id,
                diagnostics,
            );
        } else {
            link_attrs.push(PreparedAttr::Static {
                name: ATTR_PREFETCH.to_owned(),
                value: Some("hover".to_owned()),
            });
        }

        if let Some(ac_attr) = active_class_attr {
            self.lower_link_string_attr(
                ac_attr,
                ATTR_ACTIVE_CLASS,
                |_| None,
                &mut link_attrs,
                &mut link_needs_node_id,
                diagnostics,
            );
        }

        for (attr_opt, data_name) in [(exact_attr, ATTR_EXACT), (replace_attr, ATTR_REPLACE)] {
            if let Some(a) = attr_opt {
                self.lower_link_bool_attr(
                    a,
                    data_name,
                    &mut link_attrs,
                    &mut link_needs_node_id,
                    diagnostics,
                );
            }
        }

        self.lower_html_element(
            "a",
            el,
            HtmlElementExtra {
                initial_attrs: link_attrs,
                initial_needs_node_id: link_needs_node_id,
                skip_link_props: true,
                ..HtmlElementExtra::plain(is_root)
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
