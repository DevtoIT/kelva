use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use oxc_ast::ast::{
    Argument, BindingPattern, Expression, JSXAttributeItem, JSXAttributeName, JSXAttributeValue,
    JSXChild, JSXElement, JSXElementName, JSXExpression, JSXFragment, JSXSpreadAttribute,
    LogicalOperator, ObjectPropertyKind, PropertyKey,
};
use oxc_semantic::SymbolId;
use oxc_span::{GetSpan, Span};

use kelvac_ir::wire::{ATTR_LINK, ATTR_REF, is_void_html_element};
use kelvac_ir::{
    AttrBindKind, BinOpKind, ClientChunkKind, ClientRefBinding, IrAsyncTask, IrBindTarget, IrExpr,
    IrHandlerProp, IrType, NodeSlotId, ScopeSlotId, SigSlotId, SsrInstr, TextRunSlotId, TextSegLen,
    escape_html_bytes, try_utf16_code_units,
};

use crate::capture::{
    NestedScopeVar, TrackedLocal, TrackedSignal, classify_closure_captures,
    compute_signals_kbp_needs, detect_kbp_runtime_usage, symbol_referenced_in_span,
};
use crate::diag::FrontendDiagnostic;
use crate::graph::{ImportedBinding, resolve_symbol};
use crate::verify::reject_signal_in_async_boundary;

use super::component::{KelvaCallKind, bind_pattern, classify_kelva_call, extract_lazy_modifiers};
use super::expr::ExprLowerCtx;
use super::link::extract_static_string_attr_value;
use super::{
    ChunkSpec, DiscoveredComponent, LazyHandlerInfo, LowerEmitState, LowerGraphCtx, LoweredExpr,
    build_signal_chunk_meta, coerce_expr_to_type, collect_chunk_deps, extract_fn_return_expr,
    is_expr_async, is_nullish_literal, is_type_assignable, unwrap_parens, unwrap_ts_wrappers,
};

type PropFieldList = Vec<(String, IrType)>;

pub(super) struct JsxLowerInit {
    pub(super) next_node: u32,
    pub(super) next_scope: u32,
    pub(super) next_sig: u32,
    pub(super) root_scope: ScopeSlotId,
    pub(super) mount_syms: Vec<String>,
    pub(super) mount_trigger: Option<String>,
    pub(super) mount_node: Option<NodeSlotId>,
    pub(super) tracked_signals: Vec<TrackedSignal>,
    pub(super) signal_types: HashMap<u16, IrType>,
    pub(super) computed_deps: HashMap<u16, Vec<u16>>,
    pub(super) tracked_locals: Vec<TrackedLocal>,
    pub(super) shared_mount_locals: HashSet<SymbolId>,
    pub(super) lazy_handlers: HashMap<SymbolId, LazyHandlerInfo>,
}

#[allow(clippy::struct_excessive_bools)]
pub(super) struct HtmlElementExtra {
    pub(super) initial_attrs: Vec<PreparedAttr>,
    pub(super) initial_needs_node_id: bool,
    pub(super) skip_link_props: bool,
    pub(super) skip_form_props: bool,
    pub(super) skip_form_submit: bool,
    pub(super) is_root: bool,
    pub(super) dynamic_tag: Option<IrExpr>,
}

impl HtmlElementExtra {
    pub(super) fn plain(is_root: bool) -> Self {
        Self {
            initial_attrs: Vec::new(),
            initial_needs_node_id: false,
            skip_link_props: false,
            skip_form_props: false,
            skip_form_submit: false,
            is_root,
            dynamic_tag: None,
        }
    }
}

pub(super) struct JsxLowerCtx<'a, 'b, 'c> {
    pub(super) ctx: &'b LowerGraphCtx<'a>,
    pub(super) comp: &'b DiscoveredComponent<'a>,
    pub(super) expr_ctx: &'c mut ExprLowerCtx<'a, 'b>,
    pub(super) emit: &'c mut LowerEmitState,
    next_node: u32,
    next_scope: u32,
    next_sig: u32,
    next_run: u32,
    root_scope: ScopeSlotId,
    mount_syms: Vec<String>,
    mount_trigger: Option<String>,
    mount_node: Option<NodeSlotId>,
    root_mount_attached: bool,
    tracked_signals: Vec<TrackedSignal>,
    signal_types: HashMap<u16, IrType>,
    computed_deps: HashMap<u16, Vec<u16>>,
    tracked_locals: Vec<TrackedLocal>,
    shared_mount_locals: HashSet<SymbolId>,
    lazy_handlers: HashMap<SymbolId, LazyHandlerInfo>,
    pub(super) bound_refs: Vec<(Option<SymbolId>, ClientRefBinding)>,
    nested_vars: Vec<NestedScopeVar>,
    in_async_boundary: bool,
    pub(super) slot_count: u32,
    pub(super) named_slots: BTreeSet<String>,
    pub(super) reactive_prop_fields: BTreeSet<u16>,
    pub(super) handler_props: BTreeSet<String>,
}

impl<'a, 'b, 'c> JsxLowerCtx<'a, 'b, 'c> {
    pub(super) fn new(
        ctx: &'b LowerGraphCtx<'a>,
        comp: &'b DiscoveredComponent<'a>,
        expr_ctx: &'c mut ExprLowerCtx<'a, 'b>,
        emit: &'c mut LowerEmitState,
        init: JsxLowerInit,
    ) -> Self {
        Self {
            ctx,
            comp,
            expr_ctx,
            emit,
            next_node: init.next_node,
            next_scope: init.next_scope,
            next_sig: init.next_sig,
            next_run: 0,
            root_scope: init.root_scope,
            mount_syms: init.mount_syms,
            mount_trigger: init.mount_trigger,
            mount_node: init.mount_node,
            root_mount_attached: false,
            tracked_signals: init.tracked_signals,
            signal_types: init.signal_types,
            computed_deps: init.computed_deps,
            tracked_locals: init.tracked_locals,
            shared_mount_locals: init.shared_mount_locals,
            lazy_handlers: init.lazy_handlers,
            bound_refs: Vec::new(),
            nested_vars: Vec::new(),
            in_async_boundary: false,
            slot_count: 0,
            named_slots: BTreeSet::new(),
            reactive_prop_fields: BTreeSet::new(),
            handler_props: BTreeSet::new(),
        }
    }
}

impl<'a> JsxLowerCtx<'a, '_, '_> {
    fn alloc_node(&mut self) -> NodeSlotId {
        let id = NodeSlotId(self.next_node);
        self.next_node += 1;
        id
    }

    fn alloc_scope(&mut self) -> ScopeSlotId {
        let id = ScopeSlotId(self.next_scope);
        self.next_scope += 1;
        id
    }

    fn signal_kbp_needs(&self, captured_signals: &[u16]) -> (bool, bool) {
        compute_signals_kbp_needs(
            captured_signals,
            &self.signal_types,
            &self.computed_deps,
            &self.ctx.schemas,
        )
    }

    fn alloc_sig(&mut self) -> SigSlotId {
        let id = SigSlotId(self.next_sig);
        self.next_sig += 1;
        id
    }

    fn classify_captures(&self, span: Span) -> crate::capture::CaptureSummary {
        classify_closure_captures(
            &self.expr_ctx.module.semantic,
            span,
            &self.tracked_signals,
            &self.tracked_locals,
            &self.shared_mount_locals,
            &self.nested_vars,
            false,
        )
    }

    fn encode_nested_scope(
        &mut self,
        current_scope: ScopeSlotId,
        nested_captures: &[NestedScopeVar],
        out: &mut Vec<SsrInstr>,
    ) -> ScopeSlotId {
        if nested_captures.is_empty() {
            return current_scope;
        }
        let nested_scope = self.alloc_scope();
        let captures = nested_captures
            .iter()
            .map(|v| IrExpr::Local(v.local_id))
            .collect();
        out.push(SsrInstr::EncodeScope {
            dst_scope: nested_scope,
            parent_scope: Some(current_scope),
            schema_id: None,
            captures,
            signals: Vec::new(),
        });
        nested_scope
    }

    #[allow(clippy::too_many_arguments)]
    fn push_chunk(
        &mut self,
        kind: ClientChunkKind,
        span: Span,
        captured_signals: Vec<u16>,
        captured_locals: Vec<String>,
        imports: Vec<kelvac_ir::ManifestImport>,
        module_decls: Vec<kelvac_ir::ManifestModuleDecl>,
        uses_mount_scope: bool,
        is_async: bool,
        uses_kbp_runtime: bool,
        override_code: Option<String>,
    ) -> String {
        let (signal_names, store_bindings) =
            build_signal_chunk_meta(&captured_signals, &self.tracked_signals);
        let (needs_complex_kbp, needs_schemas) = self.signal_kbp_needs(&captured_signals);
        let spec = ChunkSpec {
            source_file: &self.expr_ctx.src.display_path,
            component_name: &self.comp.name,
            kind,
            span,
            captured_signals,
            captured_locals,
            signal_names,
            store_bindings,
            imports,
            module_decls,
            uses_mount_scope,
            is_async,
            uses_kbp_runtime,
            needs_complex_kbp,
            needs_schemas,
        };
        match override_code {
            Some(code) => self.emit.chunks.push_with_code(spec, code),
            None => self.emit.chunks.push(spec, self.expr_ctx.src.source),
        }
    }

    fn synthesize_computed_if_derived(
        &mut self,
        val: LoweredExpr,
        expr_span: Span,
        out: &mut Vec<SsrInstr>,
    ) -> LoweredExpr {
        if val.reactive_signals.is_empty()
            || (val.signal.is_some() && val.reactive_signals.len() == 1)
        {
            return val;
        }

        let dep_slots: Vec<SigSlotId> = val.reactive_signals.iter().copied().collect();
        let captured_signals: Vec<u16> = dep_slots.iter().map(|s| s.0 as u16).collect();
        let caps = self.classify_captures(expr_span);
        let (imports, module_decls) =
            collect_chunk_deps(self.expr_ctx.module, self.expr_ctx.src.source, expr_span);

        let val_local = self.expr_ctx.alloc_local(val.ty);
        let sig_slot = self.alloc_sig();
        out.push(SsrInstr::Let {
            dst: val_local,
            ty: val.ty,
            expr: val.expr,
        });
        out.push(SsrInstr::AllocSignal {
            dst: sig_slot,
            ty: val.ty,
            init: IrExpr::Local(val_local),
        });
        self.signal_types.insert(sig_slot.0 as u16, val.ty);

        let raw = self
            .expr_ctx
            .src
            .source
            .get(expr_span.start as usize..expr_span.end as usize)
            .unwrap_or("");
        let uses_kbp_runtime =
            detect_kbp_runtime_usage(self.expr_ctx.src.source, expr_span, &captured_signals);
        self.computed_deps
            .insert(sig_slot.0 as u16, captured_signals.clone());
        let fn_sym = self.push_chunk(
            ClientChunkKind::ComputedFn,
            expr_span,
            captured_signals,
            caps.captured_locals,
            imports,
            module_decls,
            false,
            false,
            uses_kbp_runtime,
            Some(format!("() => ({raw})")),
        );

        out.push(SsrInstr::RegisterComputed {
            target_sig: sig_slot,
            fn_sym,
            deps: dep_slots,
        });

        let mut reactive = BTreeSet::new();
        reactive.insert(sig_slot);
        LoweredExpr {
            expr: IrExpr::Local(val_local),
            ty: val.ty,
            signal: Some(sig_slot),
            reactive_signals: reactive,
            is_live_signal_value: false,
        }
    }

    pub(super) fn ensure_mount_anchor(&mut self, out: &mut Vec<SsrInstr>) {
        if self.root_mount_attached || self.mount_syms.is_empty() {
            return;
        }
        let n = if let Some(existing) = self.mount_node {
            existing
        } else {
            let allocated = self.alloc_node();
            self.mount_node = Some(allocated);
            out.push(SsrInstr::AllocNodeId { dst: allocated });
            allocated
        };
        self.root_mount_attached = true;
        if self.mount_trigger.as_deref() == Some("v") {
            out.push(SsrInstr::WriteStaticBytes(
                b"<span aria-hidden=\"true\" style=\"display:block;width:0;height:0;overflow:hidden;pointer-events:none\""
                    .to_vec(),
            ));
        } else {
            out.push(SsrInstr::WriteStaticBytes(b"<span hidden".to_vec()));
        }
        out.push(SsrInstr::WriteNodeIdAttr {
            node: n,
            has_user_id: false,
        });
        out.push(SsrInstr::WriteMountAttr {
            node: n,
            mount_syms: self.mount_syms.clone(),
            scope: self.root_scope,
            trigger: self.mount_trigger.clone(),
        });
        out.push(SsrInstr::WriteStaticBytes(b"></span>".to_vec()));
    }

    fn alloc_run(&mut self) -> TextRunSlotId {
        let id = TextRunSlotId(self.next_run);
        self.next_run += 1;
        id
    }

    fn match_handler_prop_expr(&self, expr: &Expression<'_>) -> Option<String> {
        match unwrap_parens(expr) {
            Expression::Identifier(id) => {
                let sym = self.expr_ctx.resolve_ident_symbol(id)?;
                self.expr_ctx.destructured_handlers.get(&sym).cloned()
            }
            Expression::StaticMemberExpression(mem) => {
                let Expression::Identifier(obj_id) = unwrap_parens(&mem.object) else {
                    return None;
                };
                let sym = self.expr_ctx.resolve_ident_symbol(obj_id)?;
                if self.expr_ctx.props_symbol != Some(sym) {
                    return None;
                }
                let prop_name = mem.property.name.as_str();
                let is_handler = parse_event_attr_name(prop_name).is_some()
                    || matches!(self.comp.props_type, IrType::Struct(sid) if self
                        .ctx
                        .schemas
                        .get_struct_handler_props(sid)
                        .iter()
                        .any(|h| h == prop_name));
                is_handler.then(|| prop_name.to_owned())
            }
            _ => None,
        }
    }

    fn match_slot_prop_expr(&self, expr: &Expression<'_>) -> Option<MatchedSlot> {
        match unwrap_parens(expr) {
            Expression::Identifier(id) => {
                let sym = self.expr_ctx.resolve_ident_symbol(id)?;
                self.expr_ctx.destructured_slots.get(&sym).map(|opt| {
                    opt.as_ref()
                        .map_or(MatchedSlot::Default, |n| MatchedSlot::Named(n.clone()))
                })
            }
            Expression::StaticMemberExpression(mem) => {
                let Expression::Identifier(obj_id) = unwrap_parens(&mem.object) else {
                    return None;
                };
                let sym = self.expr_ctx.resolve_ident_symbol(obj_id)?;
                if self.expr_ctx.props_symbol != Some(sym) {
                    return None;
                }
                let prop_name = mem.property.name.as_str();
                let is_slot = if let IrType::Struct(sid) = self.comp.props_type {
                    self.ctx
                        .schemas
                        .get_struct_slot_props(sid)
                        .iter()
                        .any(|s| s == prop_name)
                        || (prop_name == "children"
                            && self
                                .ctx
                                .schemas
                                .get_struct(sid)
                                .is_none_or(|s| !s.fields.iter().any(|f| f.name == "children")))
                } else {
                    prop_name == "children"
                };
                if is_slot {
                    Some(if prop_name == "children" {
                        MatchedSlot::Default
                    } else {
                        MatchedSlot::Named(prop_name.to_owned())
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn lower_jsx_children(
        &mut self,
        children: &'a [JSXChild<'a>],
        current_scope: ScopeSlotId,
        is_root: bool,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        for child in children {
            match child {
                JSXChild::Text(t) => {
                    let norm = normalize_jsx_text(t.value.as_str());
                    if !norm.is_empty() {
                        out.push(SsrInstr::WriteStaticBytes(escape_html_bytes(&norm)));
                    }
                }
                JSXChild::Element(el) => {
                    self.lower_jsx_element(el, current_scope, is_root, out, diagnostics);
                }
                JSXChild::Fragment(f) => {
                    self.lower_jsx_children(&f.children, current_scope, is_root, out, diagnostics);
                }
                JSXChild::ExpressionContainer(ec) => {
                    if let Some(e) = ec.expression.as_expression() {
                        self.lower_jsx_dynamic_expr(e, None, current_scope, out, diagnostics);
                    }
                }
                JSXChild::Spread(spread) => {
                    self.lower_spread_child(&spread.expression, out, diagnostics);
                }
            }
        }
    }

    fn lookup_component(&self, name: &str) -> Option<u32> {
        resolve_symbol(
            self.ctx.parsed,
            self.comp.module_id,
            name,
            |mod_id, sym| self.ctx.comp_index.get(&(mod_id, sym.to_owned())).copied(),
            |mod_id| self.ctx.default_comp_index.get(&mod_id).copied(),
        )
    }

    fn resolve_component_element(&self, name: &JSXElementName<'_>) -> Option<u32> {
        if let JSXElementName::MemberExpression(mem) = name {
            if let oxc_ast::ast::JSXMemberExpressionObject::IdentifierReference(ns_id) = &mem.object
                && let Some(&(target_mod, ImportedBinding::Namespace)) =
                    self.expr_ctx.module.local_imports.get(ns_id.name.as_str())
            {
                return self
                    .ctx
                    .comp_index
                    .get(&(target_mod, mem.property.name.as_str().to_owned()))
                    .copied();
            }
            None
        } else {
            let tag = jsx_element_name(name);
            if is_component_tag(&tag) {
                self.lookup_component(&tag)
            } else {
                None
            }
        }
    }

    pub(super) fn lower_return_expr(
        &mut self,
        expr: &'a Expression<'a>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        match unwrap_parens(expr) {
            Expression::JSXElement(el) => {
                self.lower_jsx_element(el, current_scope, true, out, diagnostics);
            }
            Expression::JSXFragment(frag) => {
                self.lower_jsx_children(&frag.children, current_scope, true, out, diagnostics);
            }
            other => {
                self.lower_jsx_dynamic_expr(other, None, current_scope, out, diagnostics);
            }
        }
    }

    fn lower_spread_child(
        &mut self,
        expr: &'a Expression<'a>,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let Some(iter_val) = self.expr_ctx.lower_expr(expr, diagnostics) else {
            return;
        };
        let item_ty = match iter_val.ty {
            IrType::List(tid) | IrType::Set(tid) => self
                .ctx
                .schemas
                .resolve_type_id(tid)
                .unwrap_or(IrType::Utf8Str),
            IrType::Map(_, vid) => self
                .ctx
                .schemas
                .resolve_type_id(vid)
                .unwrap_or(IrType::Utf8Str),
            _ => IrType::Utf8Str,
        };
        let item_var = self.expr_ctx.alloc_local(item_ty);
        let mut body = Vec::new();
        emit_value_write(
            &LoweredExpr::plain(IrExpr::Local(item_var), item_ty),
            &mut body,
        );
        out.push(SsrInstr::ForEach {
            item_var,
            item_ty,
            iter: iter_val.expr,
            body,
        });
    }

    fn is_kelva_builtin(&self, tag: &str, canonical: &str, name: &str) -> bool {
        let explicit = self
            .expr_ctx
            .module
            .kelva_imports
            .get(tag)
            .map(String::as_str);
        explicit == Some(name) || (canonical == name && self.lookup_component(tag).is_none())
    }

    fn resolve_dynamic_tag_expr(&self, name: &JSXElementName<'_>) -> Option<IrExpr> {
        let JSXElementName::IdentifierReference(id) = name else {
            return None;
        };
        let sym = self.expr_ctx.resolve_ident_symbol(id)?;
        if let Some(&(local_id, ty)) = self.expr_ctx.local_symbols.get(&sym)
            && matches!(ty, IrType::Utf8Str | IrType::Option(_))
        {
            Some(IrExpr::Local(local_id))
        } else if let Some(&(f_idx, ty)) = self.expr_ctx.destructured_props.get(&sym)
            && matches!(ty, IrType::Utf8Str | IrType::Option(_))
        {
            Some(IrExpr::Field {
                base: Box::new(IrExpr::Props),
                field_idx: f_idx,
                ty,
            })
        } else if let Some(sig) = self.expr_ctx.signals.get(&sym)
            && matches!(sig.ty, IrType::Utf8Str | IrType::Option(_))
        {
            Some(IrExpr::Local(sig.val_local))
        } else {
            None
        }
    }

    fn lower_jsx_element(
        &mut self,
        el: &'a JSXElement<'a>,
        current_scope: ScopeSlotId,
        is_root: bool,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        if let JSXElementName::MemberExpression(_) = &el.opening_element.name {
            let tag = jsx_element_name(&el.opening_element.name);
            if let Some(comp_idx) = self.resolve_component_element(&el.opening_element.name) {
                self.lower_child_component_by_idx(
                    el,
                    &tag,
                    comp_idx,
                    current_scope,
                    out,
                    diagnostics,
                );
                return;
            }
            self.expr_ctx.push_err_help(
                diagnostics,
                el.opening_element.name.span(),
                "E0304",
                format!("unresolved member expression JSX element `<{tag}>`"),
                "import the namespace (`import * as Icons from ...`) or import the component directly",
            );
            return;
        }

        let tag = jsx_element_name(&el.opening_element.name);

        if is_component_tag(&tag) {
            let canonical = self
                .expr_ctx
                .module
                .kelva_symbol(&tag)
                .unwrap_or(&tag)
                .to_owned();
            if canonical == "AsyncBoundary" {
                self.lower_async_boundary(el, current_scope, out, diagnostics);
                return;
            }
            if self.is_kelva_builtin(&tag, &canonical, "Slot") {
                let mut slot_name: Option<String> = None;
                for attr in &el.opening_element.attributes {
                    if let JSXAttributeItem::Attribute(a) = attr
                        && jsx_attr_name(&a.name) == "name"
                        && let Some(val) = &a.value
                    {
                        slot_name = extract_static_string_attr_value(val);
                    }
                }
                let mut fallback = Vec::new();
                self.lower_jsx_children(
                    &el.children,
                    current_scope,
                    false,
                    &mut fallback,
                    diagnostics,
                );
                if let Some(ref name) = slot_name {
                    self.named_slots.insert(name.clone());
                } else {
                    self.slot_count += 1;
                }
                out.push(SsrInstr::RenderSlot {
                    name: slot_name,
                    fallback,
                });
                return;
            }
            if self.is_kelva_builtin(&tag, &canonical, "Link") {
                self.lower_link_element(el, current_scope, is_root, out, diagnostics);
                return;
            }
            if self.is_kelva_builtin(&tag, &canonical, "Form") {
                self.lower_form_element(el, current_scope, is_root, out, diagnostics);
                return;
            }
            if let Some(comp_idx) = self.lookup_component(&tag) {
                self.lower_child_component_by_idx(
                    el,
                    &tag,
                    comp_idx,
                    current_scope,
                    out,
                    diagnostics,
                );
                return;
            }
            if let Some(dyn_expr) = self.resolve_dynamic_tag_expr(&el.opening_element.name) {
                self.lower_html_element(
                    &tag,
                    el,
                    HtmlElementExtra {
                        dynamic_tag: Some(dyn_expr),
                        ..HtmlElementExtra::plain(is_root)
                    },
                    current_scope,
                    out,
                    diagnostics,
                );
                return;
            }
            self.lower_child_component(el, &tag, current_scope, out, diagnostics);
            return;
        }

        self.lower_html_element(
            &tag,
            el,
            HtmlElementExtra::plain(is_root),
            current_scope,
            out,
            diagnostics,
        );
    }

    pub(super) fn lower_html_element(
        &mut self,
        tag: &str,
        el: &'a JSXElement<'a>,
        extra: HtmlElementExtra,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut has_user_id = false;
        let mut user_id: Option<String> = None;
        let mut has_data_kv_ref = false;
        let mut ref_name: Option<String> = None;
        let mut ref_symbol: Option<SymbolId> = None;
        let mut needs_node_id = extra.initial_needs_node_id;

        let attach_mount =
            extra.is_root && !self.root_mount_attached && !self.mount_syms.is_empty();
        if attach_mount {
            needs_node_id = true;
            self.root_mount_attached = true;
        }

        let mut prepared_attrs: Vec<PreparedAttr> = extra.initial_attrs;
        let mut nested_scope_instrs: Vec<SsrInstr> = Vec::new();

        for attr in &el.opening_element.attributes {
            let a = match attr {
                JSXAttributeItem::Attribute(a) => a,
                JSXAttributeItem::SpreadAttribute(spread) => {
                    self.lower_html_spread_attr(
                        spread,
                        extra.skip_link_props,
                        extra.skip_form_props,
                        &mut needs_node_id,
                        &mut prepared_attrs,
                        &mut nested_scope_instrs,
                        diagnostics,
                    );
                    continue;
                }
            };
            let raw_name = jsx_attr_name(&a.name);
            if extra.skip_link_props && is_link_prop(&raw_name) {
                continue;
            }
            if extra.skip_form_props && is_form_special_prop(&raw_name) {
                continue;
            }
            if extra.skip_form_submit && is_form_submit_prop(&raw_name) {
                continue;
            }
            let attr_name = if raw_name == "className" {
                "class".to_owned()
            } else {
                raw_name
            };

            if attr_name == "ref" {
                needs_node_id = true;
                let mut resolved_name = "ref".to_owned();
                if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
                    && let Some(Expression::Identifier(id)) =
                        ec.expression.as_expression().map(unwrap_parens)
                {
                    id.name.as_str().clone_into(&mut resolved_name);
                    if let Some(sym) = self.expr_ctx.resolve_ident_symbol(id) {
                        ref_symbol = Some(sym);
                    }
                }
                ref_name = Some(resolved_name);
                continue;
            }

            if attr_name == "id" {
                has_user_id = true;
                if let Some(val) = &a.value {
                    user_id = extract_static_string_attr_value(val);
                }
            }

            if attr_name == ATTR_REF {
                has_data_kv_ref = true;
            }

            match parse_event_attr_with_modifiers(&attr_name) {
                Err(bad_mod) => {
                    self.expr_ctx.push_err_help(
                        diagnostics,
                        a.span,
                        "E0304",
                        format!("unrecognized event modifier `${bad_mod}` on `{attr_name}`"),
                        "supported event modifiers are `$prevent`, `$stop`, and `$self`",
                    );
                    continue;
                }
                Ok(Some((event_name, attr_mods))) => {
                    if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
                        && let Some(e) = ec.expression.as_expression()
                    {
                        if let Some(prop_name) = self.match_handler_prop_expr(e) {
                            self.handler_props.insert(prop_name.clone());
                            prepared_attrs.push(PreparedAttr::ForwardedEvent {
                                event: event_name,
                                prop_name,
                                modifiers: attr_mods,
                            });
                            continue;
                        }
                        let (chunk_sym, uses_mount_scope, nested_captures, lazy_mods) =
                            self.prepare_event_handler(e, diagnostics);
                        let action_scope = self.encode_nested_scope(
                            current_scope,
                            &nested_captures,
                            &mut nested_scope_instrs,
                        );
                        prepared_attrs.push(PreparedAttr::Event(PreparedEvent {
                            event: event_name,
                            chunk_sym,
                            scope: action_scope,
                            uses_mount_scope,
                            modifiers: attr_mods | lazy_mods,
                        }));
                    } else {
                        self.expr_ctx.push_err_help(
                            diagnostics,
                            a.span,
                            "E0304",
                            format!("event handler `{attr_name}` requires a function expression"),
                            format!(
                                "use `{attr_name}={{lazy$(...)}}` or `{attr_name}={{() => ...}}`"
                            ),
                        );
                    }
                    continue;
                }
                Ok(None) => {}
            }

            if attr_name.starts_with("on")
                && attr_name.len() > 2
                && attr_name.as_bytes()[2].is_ascii_uppercase()
                && !attr_name.ends_with('$')
            {
                self.expr_ctx.push_err_help(
                    diagnostics,
                    a.span,
                    "E0304",
                    format!("DOM event handler `{attr_name}` must use the `$` suffix in Kelva"),
                    format!("use `{attr_name}$={{lazy$(...)}}` or `{attr_name}$={{() => ...}}`"),
                );
                continue;
            }

            match &a.value {
                None => {
                    prepared_attrs.push(PreparedAttr::Static {
                        name: attr_name,
                        value: None,
                    });
                }
                Some(JSXAttributeValue::StringLiteral(s)) => {
                    prepared_attrs.push(PreparedAttr::Static {
                        name: attr_name,
                        value: Some(s.value.as_str().unwrap_or("").to_owned()),
                    });
                }
                Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                    if let Some(e) = ec.expression.as_expression() {
                        self.lower_html_expr_attr(
                            attr_name,
                            e,
                            &mut needs_node_id,
                            &mut prepared_attrs,
                            &mut nested_scope_instrs,
                            diagnostics,
                        );
                    }
                }
                _ => {}
            }
        }

        if let Some(name) = &ref_name
            && !has_data_kv_ref
        {
            prepared_attrs.push(PreparedAttr::Static {
                name: ATTR_REF.to_owned(),
                value: Some(name.clone()),
            });
        }

        let normalized_children = classify_jsx_children(&el.children);
        let child_plan = self.plan_children(&normalized_children, diagnostics);
        if child_plan.needs_parent_node {
            needs_node_id = true;
        }

        let mut post_tag_bindings: Vec<SsrInstr> = Vec::new();
        out.extend(nested_scope_instrs);

        let node_id = if needs_node_id {
            let n = if attach_mount && let Some(prealloc) = self.mount_node {
                prealloc
            } else {
                let allocated = self.alloc_node();
                out.push(SsrInstr::AllocNodeId { dst: allocated });
                if attach_mount {
                    self.mount_node = Some(allocated);
                }
                allocated
            };
            if let Some(name) = ref_name {
                self.bound_refs.push((
                    ref_symbol,
                    ClientRefBinding {
                        ref_name: name.clone(),
                        node_slot: n.0,
                        has_user_id,
                        user_id,
                    },
                ));
                out.push(SsrInstr::KeepNodeRef {
                    node: n,
                    ref_name: name,
                });
            }
            Some(n)
        } else {
            None
        };

        if let Some(tag_expr) = &extra.dynamic_tag {
            out.push(SsrInstr::OpenDynamicTag {
                tag_expr: tag_expr.clone(),
            });
        } else {
            out.push(SsrInstr::WriteStaticBytes(format!("<{tag}").into_bytes()));
        }

        self.emit_html_attrs(prepared_attrs, node_id, out, &mut post_tag_bindings);

        if let Some(n) = node_id {
            out.push(SsrInstr::WriteNodeIdAttr {
                node: n,
                has_user_id,
            });
            if attach_mount && !self.mount_syms.is_empty() {
                out.push(SsrInstr::WriteMountAttr {
                    node: n,
                    mount_syms: self.mount_syms.clone(),
                    scope: self.root_scope,
                    trigger: self.mount_trigger.clone(),
                });
            }
        }

        out.push(SsrInstr::WriteStaticBytes(b">".to_vec()));

        if extra.dynamic_tag.is_none() && is_void_html_element(tag) {
            out.extend(post_tag_bindings);
            return;
        }

        let mut post_close_instrs = Vec::new();
        self.emit_planned_children(
            child_plan,
            node_id,
            current_scope,
            out,
            &mut post_close_instrs,
            diagnostics,
        );

        if let Some(tag_expr) = extra.dynamic_tag {
            out.push(SsrInstr::CloseDynamicTag { tag_expr });
        } else {
            out.push(SsrInstr::WriteStaticBytes(format!("</{tag}>").into_bytes()));
        }
        out.extend(post_tag_bindings);
        out.extend(post_close_instrs);
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_html_spread_attr(
        &mut self,
        spread: &'a JSXSpreadAttribute<'a>,
        skip_link_props: bool,
        skip_form_props: bool,
        needs_node_id: &mut bool,
        prepared_attrs: &mut Vec<PreparedAttr>,
        nested_scope_instrs: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let Some(val) = self.expr_ctx.lower_expr(&spread.argument, diagnostics) else {
            return;
        };
        match val.ty {
            IrType::Struct(_) => {
                let Some(fields) = self.expr_ctx.struct_fields(val.ty) else {
                    return;
                };
                let base_ref =
                    self.expr_ctx
                        .materialize_base(val.expr, val.ty, nested_scope_instrs);
                for (f_idx, (raw_fname, fty)) in fields.into_iter().enumerate() {
                    if skip_link_props && is_link_prop(&raw_fname) {
                        continue;
                    }
                    if skip_form_props && is_form_special_prop(&raw_fname) {
                        continue;
                    }
                    let aname = if raw_fname == "className" {
                        "class".to_owned()
                    } else {
                        raw_fname
                    };
                    let fexpr = IrExpr::Field {
                        base: Box::new(base_ref.clone()),
                        field_idx: f_idx as u16,
                        ty: fty,
                    };
                    let is_bool = is_boolean_html_attr(&aname) || fty == IrType::Bool;
                    let (final_expr, final_ty, kind) = if is_bool {
                        (
                            to_bool_expr(fexpr, fty),
                            IrType::Bool,
                            AttrBindKind::BoolAttr,
                        )
                    } else {
                        (fexpr, fty, AttrBindKind::Attr)
                    };
                    if !val.reactive_signals.is_empty()
                        || direct_prop_field_idx(&final_expr).is_some()
                    {
                        *needs_node_id = true;
                    }
                    prepared_attrs.push(PreparedAttr::Dynamic {
                        name: aname,
                        val: LoweredExpr::with_reactive(
                            final_expr,
                            final_ty,
                            val.reactive_signals.clone(),
                        ),
                        kind,
                    });
                }
            }
            IrType::Map(_, _) => {
                prepared_attrs.push(PreparedAttr::DynamicMap(val.expr));
            }
            other => {
                self.expr_ctx.push_err(
                    diagnostics,
                    spread.span,
                    "E0303",
                    format!(
                        "spread attributes require a struct or `Record<string, ...>`, got `{}`",
                        self.ctx.schemas.display_type(other),
                    ),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_dynamic_attr(
        &mut self,
        name: String,
        val: LoweredExpr,
        span: Span,
        kind: AttrBindKind,
        needs_node_id: &mut bool,
        prepared_attrs: &mut Vec<PreparedAttr>,
        nested_scope_instrs: &mut Vec<SsrInstr>,
    ) {
        let val = self.synthesize_computed_if_derived(val, span, nested_scope_instrs);
        if !val.reactive_signals.is_empty() || direct_prop_field_idx(&val.expr).is_some() {
            *needs_node_id = true;
        }
        prepared_attrs.push(PreparedAttr::Dynamic { name, val, kind });
    }

    fn lower_html_expr_attr(
        &mut self,
        attr_name: String,
        e: &'a Expression<'a>,
        needs_node_id: &mut bool,
        prepared_attrs: &mut Vec<PreparedAttr>,
        nested_scope_instrs: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        if let Some(class_name) = attr_name.strip_prefix("class:").map(str::to_owned) {
            if let Some(mut val) = self.expr_ctx.lower_expr(e, diagnostics) {
                coerce_lowered_bool(&mut val);
                self.push_dynamic_attr(
                    class_name,
                    val,
                    e.span(),
                    AttrBindKind::ClassToggle,
                    needs_node_id,
                    prepared_attrs,
                    nested_scope_instrs,
                );
            }
            return;
        }
        if let Some(style_prop) = attr_name.strip_prefix("style:").map(str::to_owned) {
            if let Some(val) = self.expr_ctx.lower_expr(e, diagnostics) {
                self.push_dynamic_attr(
                    style_prop,
                    val,
                    e.span(),
                    AttrBindKind::StyleProp,
                    needs_node_id,
                    prepared_attrs,
                    nested_scope_instrs,
                );
            }
            return;
        }
        if attr_name == "style"
            && let Expression::ObjectExpression(obj) = unwrap_parens(e)
        {
            for prop in &obj.properties {
                let ObjectPropertyKind::ObjectProperty(p) = prop else {
                    self.expr_ctx.push_err(
                        diagnostics,
                        prop.span(),
                        "E0304",
                        "spread properties in inline `style` objects are not supported",
                    );
                    continue;
                };
                let prop_key = match &p.key {
                    PropertyKey::StaticIdentifier(id) => camel_to_kebab(id.name.as_str()),
                    PropertyKey::StringLiteral(s) => s.value.as_str().unwrap_or("").to_owned(),
                    _ => {
                        self.expr_ctx.push_err(
                            diagnostics,
                            p.span,
                            "E0304",
                            "computed property keys in inline `style` objects are not supported",
                        );
                        continue;
                    }
                };
                if let Some(val) = self.expr_ctx.lower_expr(&p.value, diagnostics) {
                    self.push_dynamic_attr(
                        prop_key,
                        val,
                        p.value.span(),
                        AttrBindKind::StyleProp,
                        needs_node_id,
                        prepared_attrs,
                        nested_scope_instrs,
                    );
                }
            }
            return;
        }
        if let Some(mut val) = self.expr_ctx.lower_expr(e, diagnostics) {
            let kind = if is_boolean_html_attr(&attr_name) || val.ty == IrType::Bool {
                coerce_lowered_bool(&mut val);
                AttrBindKind::BoolAttr
            } else {
                AttrBindKind::Attr
            };
            self.push_dynamic_attr(
                attr_name,
                val,
                e.span(),
                kind,
                needs_node_id,
                prepared_attrs,
                nested_scope_instrs,
            );
        }
    }

    fn emit_html_attrs(
        &mut self,
        prepared_attrs: Vec<PreparedAttr>,
        node_id: Option<NodeSlotId>,
        out: &mut Vec<SsrInstr>,
        post_tag_bindings: &mut Vec<SsrInstr>,
    ) {
        let mut style_entries: Vec<(String, LoweredExpr)> = Vec::new();
        let mut static_style: Option<String> = None;
        let mut dynamic_styles: Vec<LoweredExpr> = Vec::new();
        let mut static_classes: Vec<String> = Vec::new();
        let mut dynamic_classes: Vec<LoweredExpr> = Vec::new();
        let mut class_toggles: Vec<(String, LoweredExpr)> = Vec::new();

        for attr in prepared_attrs {
            match attr {
                PreparedAttr::Static { name, value } => {
                    if name == "class" {
                        if let Some(v) = value
                            && !v.is_empty()
                        {
                            static_classes.push(v);
                        }
                        continue;
                    }
                    if name == "style" {
                        if let Some(v) = value
                            && !v.is_empty()
                        {
                            if let Some(existing) = &mut static_style {
                                if !existing.ends_with(';') {
                                    existing.push(';');
                                }
                                existing.push_str(&v);
                            } else {
                                static_style = Some(v);
                            }
                        }
                        continue;
                    }
                    match value {
                        Some(v) => {
                            let mut bytes = format!(" {name}=\"").into_bytes();
                            bytes.extend_from_slice(&escape_html_bytes(&v));
                            bytes.push(b'"');
                            out.push(SsrInstr::WriteStaticBytes(bytes));
                        }
                        None => {
                            out.push(SsrInstr::WriteStaticBytes(format!(" {name}").into_bytes()));
                        }
                    }
                }
                PreparedAttr::Dynamic { name, val, kind } => {
                    if let Some(n) = node_id {
                        for &sig in &val.reactive_signals {
                            post_tag_bindings.push(SsrInstr::BindDom {
                                sig,
                                target: IrBindTarget::Attr {
                                    node: n,
                                    name: name.clone(),
                                    kind,
                                },
                            });
                        }
                        if val.reactive_signals.is_empty()
                            && let Some(f_idx) = direct_prop_field_idx(&val.expr)
                        {
                            self.reactive_prop_fields.insert(f_idx);
                            post_tag_bindings.push(SsrInstr::BindPropDom {
                                prop_field_idx: f_idx,
                                target: IrBindTarget::Attr {
                                    node: n,
                                    name: name.clone(),
                                    kind,
                                },
                            });
                        }
                    }
                    match kind {
                        AttrBindKind::BoolAttr => {
                            out.push(SsrInstr::If {
                                cond: val.expr,
                                then_body: vec![SsrInstr::WriteStaticBytes(
                                    format!(" {name}").into_bytes(),
                                )],
                                else_body: Vec::new(),
                            });
                        }
                        AttrBindKind::ClassToggle => class_toggles.push((name, val)),
                        AttrBindKind::StyleProp => style_entries.push((name, val)),
                        AttrBindKind::Attr if name == "class" => {
                            dynamic_classes.push(val);
                        }
                        AttrBindKind::Attr if name == "style" => {
                            dynamic_styles.push(val);
                        }
                        AttrBindKind::Attr => {
                            out.push(SsrInstr::WriteStaticBytes(
                                format!(" {name}=\"").into_bytes(),
                            ));
                            emit_value_write(&val, out);
                            out.push(SsrInstr::WriteStaticBytes(b"\"".to_vec()));
                        }
                    }
                }
                PreparedAttr::Event(ev) => {
                    let mount_node = if ev.uses_mount_scope {
                        self.mount_node
                    } else {
                        None
                    };
                    out.push(SsrInstr::WriteActionAttr {
                        event: ev.event,
                        chunk_sym: ev.chunk_sym,
                        scope: ev.scope,
                        mount_node,
                        modifiers: ev.modifiers,
                    });
                }
                PreparedAttr::ForwardedEvent {
                    event,
                    prop_name,
                    modifiers,
                } => {
                    out.push(SsrInstr::WriteForwardedActionAttr {
                        event,
                        prop_name,
                        modifiers,
                    });
                }
                PreparedAttr::DynamicMap(expr) => {
                    out.push(SsrInstr::WriteDynamicAttrs { expr });
                }
            }
        }

        if !static_classes.is_empty() || !dynamic_classes.is_empty() || !class_toggles.is_empty() {
            let mut prefix = b" class=\"".to_vec();
            let mut has_prev_class = false;
            for (idx, cls) in static_classes.iter().enumerate() {
                if idx > 0 {
                    prefix.push(b' ');
                }
                prefix.extend_from_slice(&escape_html_bytes(cls));
                has_prev_class = true;
            }
            out.push(SsrInstr::WriteStaticBytes(prefix));
            for val in &dynamic_classes {
                if has_prev_class {
                    out.push(SsrInstr::WriteStaticBytes(b" ".to_vec()));
                }
                emit_value_write(val, out);
                has_prev_class = true;
            }
            for (idx, (name, val)) in class_toggles.iter().enumerate() {
                let mut bytes = Vec::with_capacity(name.len() + 1);
                if has_prev_class || idx > 0 {
                    bytes.push(b' ');
                }
                bytes.extend_from_slice(&escape_html_bytes(name));
                out.push(SsrInstr::If {
                    cond: val.expr.clone(),
                    then_body: vec![SsrInstr::WriteStaticBytes(bytes)],
                    else_body: Vec::new(),
                });
            }
            out.push(SsrInstr::WriteStaticBytes(b"\"".to_vec()));
        }

        if static_style.is_some() || !dynamic_styles.is_empty() || !style_entries.is_empty() {
            let mut prefix = b" style=\"".to_vec();
            let mut need_sep = false;
            if let Some(base) = &static_style {
                prefix.extend_from_slice(&escape_html_bytes(base));
                need_sep = !base.trim_end().ends_with(';');
            }
            out.push(SsrInstr::WriteStaticBytes(prefix));
            for val in &dynamic_styles {
                if need_sep {
                    out.push(SsrInstr::WriteStaticBytes(b";".to_vec()));
                }
                emit_value_write(val, out);
                need_sep = true;
            }
            for (prop_name, val) in &style_entries {
                let mut prop_prefix = Vec::with_capacity(prop_name.len() + 2);
                if need_sep {
                    prop_prefix.push(b';');
                }
                prop_prefix.extend_from_slice(&escape_html_bytes(prop_name));
                prop_prefix.push(b':');
                out.push(SsrInstr::WriteStaticBytes(prop_prefix));
                emit_value_write(val, out);
                need_sep = true;
            }
            out.push(SsrInstr::WriteStaticBytes(b"\"".to_vec()));
        }
    }

    fn prepare_event_handler(
        &mut self,
        expr: &'a Expression<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> (String, bool, Vec<NestedScopeVar>, u8) {
        match unwrap_parens(expr) {
            Expression::Identifier(id) => {
                if let Some(sym) = self.expr_ctx.resolve_ident_symbol(id)
                    && let Some(info) = self.lazy_handlers.get(&sym)
                {
                    let caps = self.classify_captures(info.span);
                    return (
                        info.chunk_sym.clone(),
                        info.uses_mount_scope,
                        caps.nested_captures,
                        info.modifiers,
                    );
                }
            }
            Expression::CallExpression(call) => {
                if let Some(KelvaCallKind::Lazy(_)) =
                    classify_kelva_call(self.expr_ctx.module, expr)
                    && let Some(arg) = call.arguments.first().and_then(Argument::as_expression)
                {
                    let mods = call
                        .arguments
                        .get(1)
                        .and_then(Argument::as_expression)
                        .map_or(0, |opt| {
                            extract_lazy_modifiers(self.expr_ctx.src, opt, diagnostics)
                        });
                    let (sym, uses_mount, nested) = self.register_inline_handler(arg);
                    return (sym, uses_mount, nested, mods);
                }
            }
            _ => {}
        }

        let (sym, uses_mount, nested) = self.register_inline_handler(expr);
        (sym, uses_mount, nested, 0)
    }

    fn register_inline_handler(
        &mut self,
        fn_expr: &'a Expression<'a>,
    ) -> (String, bool, Vec<NestedScopeVar>) {
        let span = fn_expr.span();
        let caps = self.classify_captures(span);
        let (imports, module_decls) =
            collect_chunk_deps(self.expr_ctx.module, self.expr_ctx.src.source, span);
        let uses_kbp_runtime =
            detect_kbp_runtime_usage(self.expr_ctx.src.source, span, &caps.captured_signals);
        let chunk_sym = self.push_chunk(
            ClientChunkKind::LazyHandler,
            span,
            caps.captured_signals,
            caps.captured_locals,
            imports,
            module_decls,
            caps.uses_mount_scope,
            is_expr_async(fn_expr),
            uses_kbp_runtime,
            None,
        );
        (chunk_sym, caps.uses_mount_scope, caps.nested_captures)
    }

    fn plan_children(
        &mut self,
        children: &[ClassifiedChild<'a>],
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> ChildPlan<'a> {
        let mut items: Vec<PlannedChildItem<'a>> = Vec::new();
        let mut needs_parent_node = false;

        let mut i = 0;
        let has_non_text_sibling = children
            .iter()
            .any(|c| !matches!(c, ClassifiedChild::Text(_) | ClassifiedChild::Expr(_)));

        while i < children.len() {
            match &children[i] {
                ClassifiedChild::Text(_) | ClassifiedChild::Expr(_) => {
                    let mut segs: Vec<TextRunSegment> = Vec::new();
                    let mut is_structural_expr = false;

                    while i < children.len() {
                        match &children[i] {
                            ClassifiedChild::Text(t) => {
                                segs.push(TextRunSegment::Static(t.clone()));
                                i += 1;
                            }
                            ClassifiedChild::Expr(e) => {
                                if is_structural_jsx_expr(e)
                                    || self.match_slot_prop_expr(e).is_some()
                                {
                                    if segs.is_empty() {
                                        is_structural_expr = true;
                                        items.push(PlannedChildItem::StructuralExpr(e));
                                        if expr_uses_signal_for_structural(self.expr_ctx, e) {
                                            needs_parent_node = true;
                                        }
                                        i += 1;
                                    }
                                    break;
                                }
                                if let Some(lowered) = self.expr_ctx.lower_expr(e, diagnostics) {
                                    if lowered.ty == IrType::TrustedHtml {
                                        if !segs.is_empty() {
                                            items.push(PlannedChildItem::TextRun(std::mem::take(
                                                &mut segs,
                                            )));
                                        }
                                        items.push(PlannedChildItem::TrustedHtml(lowered));
                                        i += 1;
                                        break;
                                    }
                                    segs.push(TextRunSegment::Dynamic(lowered, e.span()));
                                }
                                i += 1;
                            }
                            _ => break,
                        }
                    }

                    if !is_structural_expr && !segs.is_empty() {
                        let any_reactive = segs.iter().any(|s| match s {
                            TextRunSegment::Static(_) => false,
                            TextRunSegment::Dynamic(v, _) => {
                                !v.reactive_signals.is_empty()
                                    || direct_prop_field_idx(&v.expr).is_some()
                            }
                        });
                        if any_reactive {
                            needs_parent_node = true;
                        }
                        items.push(PlannedChildItem::TextRun(segs));
                    }
                }
                ClassifiedChild::Element(el) => {
                    items.push(PlannedChildItem::Element(el));
                    i += 1;
                }
                ClassifiedChild::Fragment(frag) => {
                    items.push(PlannedChildItem::Fragment(frag));
                    i += 1;
                }
                ClassifiedChild::Spread(expr) => {
                    items.push(PlannedChildItem::Spread(expr));
                    i += 1;
                }
            }
        }

        let is_single_text_full = !has_non_text_sibling
            && items.len() == 1
            && matches!(
                items.first(),
                Some(PlannedChildItem::TextRun(segs))
                    if segs.len() == 1
                        && matches!(
                            segs.first(),
                            Some(TextRunSegment::Dynamic(v, _))
                                if v.signal.is_some()
                                    || !v.reactive_signals.is_empty()
                                    || direct_prop_field_idx(&v.expr).is_some()
                        )
            );

        ChildPlan {
            items,
            needs_parent_node,
            is_single_text_full,
        }
    }

    fn emit_planned_children(
        &mut self,
        plan: ChildPlan<'a>,
        parent_node: Option<NodeSlotId>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        post_close: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        if plan.is_single_text_full {
            if let Some(PlannedChildItem::TextRun(mut segs)) = plan.items.into_iter().next()
                && let Some(TextRunSegment::Dynamic(val, span)) = segs.pop()
            {
                let val = self.synthesize_computed_if_derived(val, span, out);
                if let Some(sig) = val.signal {
                    emit_value_write(&val, out);
                    if let Some(node) = parent_node {
                        post_close.push(SsrInstr::BindDom {
                            sig,
                            target: IrBindTarget::TextFull { node },
                        });
                    }
                } else if let Some(f_idx) = direct_prop_field_idx(&val.expr) {
                    emit_value_write(&val, out);
                    if let Some(node) = parent_node {
                        self.reactive_prop_fields.insert(f_idx);
                        post_close.push(SsrInstr::BindPropDom {
                            prop_field_idx: f_idx,
                            target: IrBindTarget::TextFull { node },
                        });
                    }
                }
            }
            return;
        }

        let mut child_node_idx: u16 = 0;
        let mut seen_variable_children = false;

        for item in plan.items {
            match item {
                PlannedChildItem::TextRun(segs) => {
                    let reactive_count = segs
                        .iter()
                        .filter(|s| match s {
                            TextRunSegment::Static(_) => false,
                            TextRunSegment::Dynamic(v, _) => {
                                !v.reactive_signals.is_empty()
                                    || direct_prop_field_idx(&v.expr).is_some()
                            }
                        })
                        .count();

                    if reactive_count == 0 {
                        for seg in segs {
                            match seg {
                                TextRunSegment::Static(s) => {
                                    out.push(SsrInstr::WriteStaticBytes(escape_html_bytes(&s)));
                                }
                                TextRunSegment::Dynamic(val, _) => {
                                    emit_value_write(&val, out);
                                }
                            }
                        }
                    } else {
                        let wrap_anchor = seen_variable_children;
                        let anchor_node = if wrap_anchor {
                            let span_node = self.alloc_node();
                            out.push(SsrInstr::AllocNodeId { dst: span_node });
                            out.push(SsrInstr::WriteStaticBytes(
                                b"<span style=\"display:contents\"".to_vec(),
                            ));
                            out.push(SsrInstr::WriteNodeIdAttr {
                                node: span_node,
                                has_user_id: false,
                            });
                            out.push(SsrInstr::WriteStaticBytes(b">".to_vec()));
                            Some(span_node)
                        } else {
                            parent_node
                        };
                        let mut seg_lens = Vec::with_capacity(segs.len());
                        let mut part_bindings: Vec<(SigSlotId, u16)> = Vec::new();
                        let mut prop_part_bindings: Vec<(u16, u16)> = Vec::new();

                        for (part_idx, seg) in segs.into_iter().enumerate() {
                            match seg {
                                TextRunSegment::Static(s) => {
                                    if let Some(units) = try_utf16_code_units(&s) {
                                        seg_lens.push(TextSegLen::StaticUtf16(units));
                                    } else {
                                        self.expr_ctx.push_err(
                                            diagnostics,
                                            self.comp.fn_ast.span(),
                                            "E0303",
                                            "static text segment adjacent to a reactive expression exceeds 65,535 UTF-16 code units",
                                        );
                                        seg_lens.push(TextSegLen::StaticUtf16(u16::MAX));
                                    }
                                    out.push(SsrInstr::WriteStaticBytes(escape_html_bytes(&s)));
                                }
                                TextRunSegment::Dynamic(val, span) => {
                                    let val = self.synthesize_computed_if_derived(val, span, out);
                                    let prop_field = if val.reactive_signals.is_empty() {
                                        direct_prop_field_idx(&val.expr)
                                    } else {
                                        None
                                    };
                                    let len_local = self.expr_ctx.alloc_local(IrType::I32);
                                    out.push(SsrInstr::WriteEscapedText {
                                        expr: val.expr,
                                        utf16_len_dst: Some(len_local),
                                    });
                                    seg_lens.push(TextSegLen::DynamicUtf16(len_local));
                                    for sig in val.reactive_signals {
                                        part_bindings.push((sig, part_idx as u16));
                                    }
                                    if let Some(f_idx) = prop_field {
                                        self.reactive_prop_fields.insert(f_idx);
                                        prop_part_bindings.push((f_idx, part_idx as u16));
                                    }
                                }
                            }
                        }

                        if wrap_anchor {
                            out.push(SsrInstr::WriteStaticBytes(b"</span>".to_vec()));
                        }

                        if let Some(node) = anchor_node {
                            let run_id = self.alloc_run();
                            let target_idx = if wrap_anchor { 0 } else { child_node_idx };
                            let target_instrs = if wrap_anchor {
                                &mut *out
                            } else {
                                &mut *post_close
                            };
                            target_instrs.push(SsrInstr::AllocTextRun {
                                dst_run: run_id,
                                node,
                                child_idx: target_idx,
                                seg_lens,
                            });
                            for (sig, part_idx) in part_bindings {
                                target_instrs.push(SsrInstr::BindDom {
                                    sig,
                                    target: IrBindTarget::TextPart {
                                        run: run_id,
                                        part_idx,
                                    },
                                });
                            }
                            for (f_idx, part_idx) in prop_part_bindings {
                                target_instrs.push(SsrInstr::BindPropDom {
                                    prop_field_idx: f_idx,
                                    target: IrBindTarget::TextPart {
                                        run: run_id,
                                        part_idx,
                                    },
                                });
                            }
                        }
                    }
                    child_node_idx += 1;
                }
                PlannedChildItem::TrustedHtml(val) => {
                    out.push(SsrInstr::WriteTrustedHtml(val.expr));
                    seen_variable_children = true;
                }
                PlannedChildItem::Element(el) => {
                    let is_variable = self.is_variable_jsx_element(el);
                    self.lower_jsx_element(el, current_scope, false, out, diagnostics);
                    if is_variable {
                        seen_variable_children = true;
                    } else {
                        child_node_idx += 1;
                    }
                }
                PlannedChildItem::Fragment(frag) => {
                    self.lower_jsx_children(&frag.children, current_scope, false, out, diagnostics);
                    seen_variable_children = true;
                }
                PlannedChildItem::StructuralExpr(expr) => {
                    self.lower_jsx_dynamic_expr(expr, parent_node, current_scope, out, diagnostics);
                    seen_variable_children = true;
                }
                PlannedChildItem::Spread(expr) => {
                    self.lower_spread_child(expr, out, diagnostics);
                    seen_variable_children = true;
                }
            }
        }
    }

    fn lower_jsx_dynamic_expr(
        &mut self,
        expr: &'a Expression<'a>,
        anchor_node: Option<NodeSlotId>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        if let Some(matched) = self.match_slot_prop_expr(expr) {
            let slot_name = match matched {
                MatchedSlot::Default => {
                    self.slot_count += 1;
                    None
                }
                MatchedSlot::Named(n) => {
                    self.named_slots.insert(n.clone());
                    Some(n)
                }
            };
            out.push(SsrInstr::RenderSlot {
                name: slot_name,
                fallback: Vec::new(),
            });
            return;
        }
        match unwrap_parens(expr) {
            Expression::LogicalExpression(log) if log.operator == LogicalOperator::And => {
                let Some(cond) = self.expr_ctx.lower_expr(&log.left, diagnostics) else {
                    return;
                };
                let cond_expr = if cond.ty == IrType::Bool {
                    cond.expr
                } else {
                    IrExpr::ToBool(Box::new(cond.expr))
                };
                let mut then_body = Vec::new();
                self.lower_jsx_branch(&log.right, current_scope, &mut then_body, diagnostics);
                out.push(SsrInstr::If {
                    cond: cond_expr,
                    then_body,
                    else_body: Vec::new(),
                });
                self.maybe_emit_structural_block(
                    log.span,
                    &cond.reactive_signals,
                    anchor_node,
                    out,
                );
            }
            Expression::LogicalExpression(log)
                if log.operator == LogicalOperator::Or && is_structural_jsx_expr(&log.right) =>
            {
                let Some(lhs) = self.expr_ctx.lower_expr(&log.left, diagnostics) else {
                    return;
                };
                let lhs_val = if lhs.ty != IrType::Bool
                    && !matches!(
                        lhs.expr,
                        IrExpr::Local(_)
                            | IrExpr::Props
                            | IrExpr::ConstNull
                            | IrExpr::ConstBool(_)
                            | IrExpr::ConstI32(_)
                            | IrExpr::ConstI64(_)
                            | IrExpr::ConstF64(_)
                            | IrExpr::ConstStr(_)
                    ) {
                    let tmp = self.expr_ctx.alloc_local(lhs.ty);
                    out.push(SsrInstr::Let {
                        dst: tmp,
                        ty: lhs.ty,
                        expr: lhs.expr,
                    });
                    LoweredExpr {
                        expr: IrExpr::Local(tmp),
                        ..lhs
                    }
                } else {
                    lhs
                };
                let cond_expr = if lhs_val.ty == IrType::Bool {
                    lhs_val.expr.clone()
                } else {
                    IrExpr::ToBool(Box::new(lhs_val.expr.clone()))
                };
                let mut then_body = Vec::new();
                if lhs_val.ty != IrType::Bool {
                    emit_value_write(&lhs_val, &mut then_body);
                }
                let mut else_body = Vec::new();
                self.lower_jsx_branch(&log.right, current_scope, &mut else_body, diagnostics);
                out.push(SsrInstr::If {
                    cond: cond_expr,
                    then_body,
                    else_body,
                });
                self.maybe_emit_structural_block(
                    log.span,
                    &lhs_val.reactive_signals,
                    anchor_node,
                    out,
                );
            }
            Expression::ConditionalExpression(tern) => {
                let Some(cond) = self.expr_ctx.lower_expr(&tern.test, diagnostics) else {
                    return;
                };
                let cond_expr = if cond.ty == IrType::Bool {
                    cond.expr
                } else {
                    IrExpr::ToBool(Box::new(cond.expr))
                };
                let mut then_body = Vec::new();
                let mut else_body = Vec::new();
                self.lower_jsx_branch(&tern.consequent, current_scope, &mut then_body, diagnostics);
                self.lower_jsx_branch(&tern.alternate, current_scope, &mut else_body, diagnostics);
                out.push(SsrInstr::If {
                    cond: cond_expr,
                    then_body,
                    else_body,
                });
                self.maybe_emit_structural_block(
                    tern.span,
                    &cond.reactive_signals,
                    anchor_node,
                    out,
                );
            }
            Expression::CallExpression(call) => {
                if self.try_lower_collection_map(call, anchor_node, current_scope, out, diagnostics)
                {
                    return;
                }
                if let Some(val) = self.expr_ctx.lower_expr(expr, diagnostics) {
                    emit_value_write(&val, out);
                }
            }
            Expression::JSXElement(el) => {
                self.lower_jsx_element(el, current_scope, false, out, diagnostics);
            }
            Expression::JSXFragment(frag) => {
                self.lower_jsx_children(&frag.children, current_scope, false, out, diagnostics);
            }
            Expression::NullLiteral(_) => {}
            Expression::Identifier(id) if id.name.as_str() == "undefined" => {}
            other => {
                if let Some(val) = self.expr_ctx.lower_expr(other, diagnostics) {
                    emit_value_write(&val, out);
                }
            }
        }
    }

    fn lower_jsx_branch(
        &mut self,
        expr: &'a Expression<'a>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        match unwrap_parens(expr) {
            Expression::Identifier(id) if id.name.as_str() == "undefined" => {}
            Expression::NullLiteral(_) | Expression::BooleanLiteral(_) => {}
            other => self.lower_jsx_dynamic_expr(other, None, current_scope, out, diagnostics),
        }
    }

    fn maybe_emit_structural_block(
        &mut self,
        span: Span,
        reactive_signals: &BTreeSet<SigSlotId>,
        anchor_node: Option<NodeSlotId>,
        out: &mut Vec<SsrInstr>,
    ) {
        let Some(anchor) = anchor_node else {
            return;
        };
        let caps = self.classify_captures(span);
        let mut all_signals: BTreeSet<SigSlotId> = reactive_signals.clone();
        for &idx in &caps.captured_signals {
            all_signals.insert(SigSlotId(u32::from(idx)));
        }
        if all_signals.is_empty() {
            return;
        }
        let captured_signals: Vec<u16> = all_signals.iter().map(|s| s.0 as u16).collect();
        let (imports, module_decls) =
            collect_chunk_deps(self.expr_ctx.module, self.expr_ctx.src.source, span);
        let uses_kbp_runtime =
            detect_kbp_runtime_usage(self.expr_ctx.src.source, span, &captured_signals);
        let block_sym = self.push_chunk(
            ClientChunkKind::StructuralBlock,
            span,
            captured_signals,
            caps.captured_locals,
            imports,
            module_decls,
            caps.uses_mount_scope,
            false,
            uses_kbp_runtime,
            None,
        );
        for sig in all_signals {
            out.push(SsrInstr::BindDom {
                sig,
                target: IrBindTarget::StructuralBlock {
                    anchor_node: anchor,
                    block_sym: block_sym.clone(),
                },
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_loop_item_pattern(
        &mut self,
        pat: &'a BindingPattern<'a>,
        item_var: kelvac_ir::LocalId,
        item_ty: IrType,
        track_nested: bool,
        bound_syms: &mut Vec<SymbolId>,
        loop_body: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        if let BindingPattern::BindingIdentifier(id) = pat {
            if let Some(sym) = id.symbol_id.get() {
                self.expr_ctx.local_symbols.insert(sym, (item_var, item_ty));
                bound_syms.push(sym);
                if track_nested {
                    self.nested_vars.push(NestedScopeVar {
                        symbol_id: sym,
                        name: id.name.as_str().to_owned(),
                        local_id: item_var,
                    });
                }
            }
            return;
        }
        let empty_rest = HashMap::new();
        let mut bound_tracked = Vec::new();
        bind_pattern(
            self.expr_ctx,
            pat,
            IrExpr::Local(item_var),
            item_ty,
            &empty_rest,
            Some(&mut bound_tracked),
            &mut |dst, ty, expr| loop_body.push(SsrInstr::Let { dst, ty, expr }),
            diagnostics,
        );
        for tl in bound_tracked {
            bound_syms.push(tl.symbol_id);
            if track_nested
                && let Some(&(local_id, _)) = self.expr_ctx.local_symbols.get(&tl.symbol_id)
            {
                self.nested_vars.push(NestedScopeVar {
                    symbol_id: tl.symbol_id,
                    name: tl.name,
                    local_id,
                });
            }
        }
    }

    fn try_lower_collection_map(
        &mut self,
        call: &'a oxc_ast::ast::CallExpression<'a>,
        anchor_node: Option<NodeSlotId>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> bool {
        let Expression::StaticMemberExpression(member) = unwrap_parens(&call.callee) else {
            return false;
        };
        if member.property.name.as_str() != "map" {
            return false;
        }
        let Some(map_cb) = call.arguments.first().and_then(Argument::as_expression) else {
            return false;
        };

        let mut filter_cb: Option<&'a Expression<'a>> = None;
        let iter_source_expr: &'a Expression<'a> = if let Expression::CallExpression(inner_call) =
            unwrap_parens(&member.object)
            && let Expression::StaticMemberExpression(inner_mem) = unwrap_parens(&inner_call.callee)
            && inner_mem.property.name.as_str() == "filter"
        {
            filter_cb = inner_call
                .arguments
                .first()
                .and_then(Argument::as_expression);
            &inner_mem.object
        } else {
            &member.object
        };

        let Some(iter_val) = self.expr_ctx.lower_expr(iter_source_expr, diagnostics) else {
            return true;
        };

        let item_ty = match iter_val.ty {
            IrType::List(tid) | IrType::Set(tid) => self
                .ctx
                .schemas
                .resolve_type_id(tid)
                .unwrap_or(IrType::Utf8Str),
            IrType::Map(_, vid) => self
                .ctx
                .schemas
                .resolve_type_id(vid)
                .unwrap_or(IrType::Utf8Str),
            other => {
                self.expr_ctx.push_err(
                    diagnostics,
                    call.span,
                    "E0303",
                    format!(
                        "cannot iterate `.map()` over non-collection type `{}`",
                        self.ctx.schemas.display_type(other),
                    ),
                );
                return true;
            }
        };

        let cb_info = extract_callback_params_and_expr(map_cb);
        let Some(map_body_expr) = cb_info.body_expr else {
            self.expr_ctx.push_err(
                diagnostics,
                map_cb.span(),
                "E0303",
                "`.map()` callback must be an inline arrow or function expression",
            );
            return true;
        };

        let filter_info = if let Some(f_cb) = filter_cb {
            let f_info = extract_callback_params_and_expr(f_cb);
            let Some(f_body_expr) = f_info.body_expr else {
                self.expr_ctx.push_err(
                    diagnostics,
                    f_cb.span(),
                    "E0303",
                    "`.filter()` callback must be an inline arrow or function expression",
                );
                return true;
            };
            Some((f_info.item_pat, f_body_expr))
        } else {
            None
        };

        let item_var = self.expr_ctx.alloc_local(item_ty);
        let mut loop_body = Vec::new();
        let prev_nested_len = self.nested_vars.len();
        let mut bound_syms: Vec<SymbolId> = Vec::new();

        if let Some(pat) = cb_info.item_pat {
            self.bind_loop_item_pattern(
                pat,
                item_var,
                item_ty,
                true,
                &mut bound_syms,
                &mut loop_body,
                diagnostics,
            );
        }

        let idx_local = cb_info.index_param.map(|(idx_sym, idx_name)| {
            let idx_id = self.expr_ctx.alloc_local(IrType::I32);
            out.push(SsrInstr::Let {
                dst: idx_id,
                ty: IrType::I32,
                expr: IrExpr::ConstI32(0),
            });
            self.expr_ctx
                .local_symbols
                .insert(idx_sym, (idx_id, IrType::I32));
            bound_syms.push(idx_sym);
            self.nested_vars.push(NestedScopeVar {
                symbol_id: idx_sym,
                name: idx_name,
                local_id: idx_id,
            });
            idx_id
        });

        let mut all_reactive_signals = iter_val.reactive_signals;

        if let Some((f_pat_opt, f_body_expr)) = filter_info {
            let mut f_bound_syms: Vec<SymbolId> = Vec::new();
            if let Some(f_pat) = f_pat_opt {
                self.bind_loop_item_pattern(
                    f_pat,
                    item_var,
                    item_ty,
                    false,
                    &mut f_bound_syms,
                    &mut loop_body,
                    diagnostics,
                );
            }
            let cond = self.expr_ctx.lower_expr(f_body_expr, diagnostics);
            for sym in f_bound_syms {
                self.expr_ctx.local_symbols.remove(&sym);
            }
            if let Some(cond) = cond {
                all_reactive_signals.extend(cond.reactive_signals);
                let mut then_body = Vec::new();
                self.lower_jsx_dynamic_expr(
                    map_body_expr,
                    None,
                    current_scope,
                    &mut then_body,
                    diagnostics,
                );
                emit_idx_increment(idx_local, &mut then_body);
                loop_body.push(SsrInstr::If {
                    cond: to_bool_expr(cond.expr, cond.ty),
                    then_body,
                    else_body: Vec::new(),
                });
            }
        } else {
            self.lower_jsx_dynamic_expr(
                map_body_expr,
                None,
                current_scope,
                &mut loop_body,
                diagnostics,
            );
            emit_idx_increment(idx_local, &mut loop_body);
        }

        for sym in bound_syms {
            self.expr_ctx.local_symbols.remove(&sym);
        }
        self.nested_vars.truncate(prev_nested_len);

        out.push(SsrInstr::ForEach {
            item_var,
            item_ty,
            iter: iter_val.expr,
            body: loop_body,
        });

        self.maybe_emit_structural_block(call.span, &all_reactive_signals, anchor_node, out);

        true
    }

    fn lower_prop_expr_for_boundary(
        &mut self,
        expr: &Expression<'_>,
        prop_name: &str,
        expected: Option<IrType>,
        span: Span,
        check_boundary: bool,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<LoweredExpr> {
        if check_boundary && self.expr_ctx.is_store_expr(expr) {
            reject_signal_in_async_boundary(self.expr_ctx.src, prop_name, span, diagnostics);
            return None;
        }
        let val = self
            .expr_ctx
            .lower_expr_with_expected(expr, expected, diagnostics)?;
        if check_boundary && val.is_live_signal_value {
            reject_signal_in_async_boundary(self.expr_ctx.src, prop_name, span, diagnostics);
        }
        Some(val)
    }

    fn lower_child_component(
        &mut self,
        el: &'a JSXElement<'a>,
        tag: &str,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let Some(comp_idx) = self.lookup_component(tag) else {
            self.expr_ctx.push_err(
                diagnostics,
                el.span,
                "E0304",
                format!("unresolved child component `<{tag}>`"),
            );
            return;
        };
        self.lower_child_component_by_idx(el, tag, comp_idx, current_scope, out, diagnostics);
    }

    fn lower_child_component_by_idx(
        &mut self,
        el: &'a JSXElement<'a>,
        tag: &str,
        comp_idx: u32,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut default_slot: Option<Vec<SsrInstr>> = None;
        let named_slots: Vec<(String, Vec<SsrInstr>)> = Vec::new();

        if has_non_empty_jsx_children(&el.children) {
            let mut slot_body = Vec::new();
            self.lower_jsx_children(
                &el.children,
                current_scope,
                false,
                &mut slot_body,
                diagnostics,
            );
            default_slot = Some(slot_body);
        }

        let child_props_type = self.ctx.components[comp_idx as usize].props_type;
        let child_fields = self.expr_ctx.struct_fields(child_props_type);
        let (child_slot_props, child_handler_props) = if let IrType::Struct(sid) = child_props_type
        {
            (
                self.ctx.schemas.get_struct_slot_props(sid).to_vec(),
                self.ctx.schemas.get_struct_handler_props(sid).to_vec(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let child_is_empty_props = child_fields.as_ref().is_some_and(Vec::is_empty);

        let ChildComponentAttrs {
            attrs_in_order,
            handler_props,
            default_slot,
            named_slots,
            spread_count,
            named_count,
        } = self.collect_child_component_attrs(
            el,
            child_props_type,
            child_fields.as_deref(),
            &child_slot_props,
            &child_handler_props,
            current_scope,
            default_slot,
            named_slots,
            out,
            diagnostics,
        );

        if child_is_empty_props {
            for item in &attrs_in_order {
                match item {
                    ChildPropAttr::Named(name, _, span) => {
                        self.expr_ctx.push_err(
                            diagnostics,
                            *span,
                            "E0304",
                            format!("component `<{tag}>` does not accept prop `{name}`"),
                        );
                    }
                    ChildPropAttr::Spread(val, span) if val.ty != child_props_type => {
                        self.expr_ctx.push_err(
                            diagnostics,
                            *span,
                            "E0304",
                            format!(
                                "spread props type `{}` does not match `<{tag}>` props type `{}`",
                                self.ctx.schemas.display_type(val.ty),
                                self.ctx.schemas.display_type(child_props_type),
                            ),
                        );
                    }
                    ChildPropAttr::Spread(_, _) => {}
                }
            }
            out.push(SsrInstr::RenderChild {
                component_idx: comp_idx,
                props_expr: IrExpr::ConstNull,
                default_slot,
                named_slots,
                prop_signals: Vec::new(),
                handler_props,
            });
            return;
        }

        if spread_count == 1
            && named_count == 0
            && let Some(ChildPropAttr::Spread(val, span)) = attrs_in_order.first()
        {
            if val.ty == child_props_type {
                out.push(SsrInstr::RenderChild {
                    component_idx: comp_idx,
                    props_expr: val.expr.clone(),
                    default_slot,
                    named_slots,
                    prop_signals: Vec::new(),
                    handler_props,
                });
                return;
            }
            if !matches!(child_props_type, IrType::Struct(_)) {
                self.expr_ctx.push_err(
                    diagnostics,
                    *span,
                    "E0304",
                    format!(
                        "spread props type `{}` does not match `<{tag}>` props type `{}`",
                        self.ctx.schemas.display_type(val.ty),
                        self.ctx.schemas.display_type(child_props_type),
                    ),
                );
                return;
            }
        }

        if spread_count == 0
            && named_count == 1
            && let Some(ChildPropAttr::Named(name, Some(val), _)) = attrs_in_order.first()
            && val.ty == child_props_type
            && !child_fields
                .as_ref()
                .is_some_and(|fields| fields.iter().any(|(fname, _)| fname == name))
        {
            let dst = self.expr_ctx.alloc_local(val.ty);
            out.push(SsrInstr::Let {
                dst,
                ty: val.ty,
                expr: val.expr.clone(),
            });
            out.push(SsrInstr::RenderChild {
                component_idx: comp_idx,
                props_expr: IrExpr::Local(dst),
                default_slot,
                named_slots,
                prop_signals: Vec::new(),
                handler_props,
            });
            return;
        }

        if let IrType::Struct(sid) = child_props_type
            && let Some(fields) = &child_fields
        {
            if let Some((props_expr, prop_signals)) = self.lower_child_struct_props(
                el.opening_element.span,
                tag,
                sid,
                fields,
                attrs_in_order,
                out,
                diagnostics,
            ) {
                out.push(SsrInstr::RenderChild {
                    component_idx: comp_idx,
                    props_expr,
                    default_slot,
                    named_slots,
                    prop_signals,
                    handler_props,
                });
            }
            return;
        }

        if named_count == 0 && spread_count == 0 {
            self.expr_ctx.push_err_help(
                diagnostics,
                el.opening_element.span,
                "E0304",
                format!(
                    "component `<{tag}>` requires props of type `{}`",
                    self.ctx.schemas.display_type(child_props_type),
                ),
                format!("pass props using `<{tag} {{...props}} />`"),
            );
            return;
        }

        self.expr_ctx.push_err_help(
            diagnostics,
            el.opening_element.span,
            "E0304",
            format!(
                "inline named props construction for non-struct component `<{tag}>` is not supported"
            ),
            format!("pass a typed props object using `<{tag} {{...childProps}} />`"),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_child_component_attrs(
        &mut self,
        el: &'a JSXElement<'a>,
        child_props_type: IrType,
        child_fields: Option<&[(String, IrType)]>,
        child_slot_props: &[String],
        child_handler_props: &[String],
        current_scope: ScopeSlotId,
        mut default_slot: Option<Vec<SsrInstr>>,
        mut named_slots: Vec<(String, Vec<SsrInstr>)>,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> ChildComponentAttrs {
        let mut attrs_in_order: Vec<ChildPropAttr> = Vec::new();
        let mut handler_props: Vec<IrHandlerProp> = Vec::new();
        let mut spread_count = 0usize;
        let mut named_count = 0usize;
        let check_boundary = self.in_async_boundary;

        for attr in &el.opening_element.attributes {
            match attr {
                JSXAttributeItem::SpreadAttribute(spread) => {
                    if let Some(val) = self.lower_prop_expr_for_boundary(
                        &spread.argument,
                        "...props",
                        Some(child_props_type),
                        spread.span,
                        check_boundary,
                        diagnostics,
                    ) {
                        spread_count += 1;
                        attrs_in_order.push(ChildPropAttr::Spread(val, spread.span));
                    }
                }
                JSXAttributeItem::Attribute(a) => {
                    let name = jsx_attr_name(&a.name);
                    let parsed_ev_mod = match parse_event_attr_with_modifiers(&name) {
                        Ok(parsed) => parsed,
                        Err(bad_mod) => {
                            self.expr_ctx.push_err_help(
                                diagnostics,
                                a.span,
                                "E0304",
                                format!("unrecognized event modifier `${bad_mod}` on `{name}`"),
                                "supported event modifiers are `$prevent`, `$stop`, and `$self`",
                            );
                            continue;
                        }
                    };
                    let is_declared_handler =
                        parsed_ev_mod.is_some() || child_handler_props.iter().any(|h| h == &name);
                    if is_declared_handler {
                        let attr_mods = parsed_ev_mod.map_or(0, |(_, m)| m);
                        if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
                            && let Some(e) = ec.expression.as_expression()
                            && !is_nullish_literal(unwrap_ts_wrappers(e))
                        {
                            if let Some(parent_prop) = self.match_handler_prop_expr(e) {
                                self.expr_ctx.push_err_help(
                                    diagnostics,
                                    a.span,
                                    "E0304",
                                    format!(
                                        "forwarding handler prop `{parent_prop}` to child component handler `{name}` is not supported"
                                    ),
                                    "attach forwarded handler props directly to HTML elements",
                                );
                                continue;
                            }
                            let (chunk_sym, uses_mount_scope, nested_captures, lazy_mods) =
                                self.prepare_event_handler(e, diagnostics);
                            let action_scope =
                                self.encode_nested_scope(current_scope, &nested_captures, out);
                            let mount_node = uses_mount_scope.then_some(self.mount_node).flatten();
                            handler_props.push(IrHandlerProp {
                                prop_name: name,
                                chunk_sym,
                                scope: action_scope,
                                mount_node,
                                modifiers: attr_mods | lazy_mods,
                            });
                        }
                        continue;
                    }
                    let is_declared_slot =
                        name == "children" || child_slot_props.iter().any(|s| s == &name);
                    match &a.value {
                        Some(JSXAttributeValue::Element(jsx_el)) => {
                            let mut slot_body = Vec::new();
                            self.lower_jsx_element(
                                jsx_el,
                                current_scope,
                                false,
                                &mut slot_body,
                                diagnostics,
                            );
                            push_slot_body(name, slot_body, &mut default_slot, &mut named_slots);
                        }
                        Some(JSXAttributeValue::Fragment(jsx_frag)) => {
                            let mut slot_body = Vec::new();
                            self.lower_jsx_children(
                                &jsx_frag.children,
                                current_scope,
                                false,
                                &mut slot_body,
                                diagnostics,
                            );
                            push_slot_body(name, slot_body, &mut default_slot, &mut named_slots);
                        }
                        Some(JSXAttributeValue::ExpressionContainer(ec))
                            if ec.expression.as_expression().is_some_and(|e| {
                                is_declared_slot
                                    || matches!(
                                        unwrap_parens(e),
                                        Expression::JSXElement(_) | Expression::JSXFragment(_)
                                    )
                            }) =>
                        {
                            if let Some(e) = ec.expression.as_expression()
                                && !is_nullish_literal(unwrap_ts_wrappers(e))
                            {
                                let mut slot_body = Vec::new();
                                self.lower_jsx_dynamic_expr(
                                    e,
                                    None,
                                    current_scope,
                                    &mut slot_body,
                                    diagnostics,
                                );
                                push_slot_body(
                                    name,
                                    slot_body,
                                    &mut default_slot,
                                    &mut named_slots,
                                );
                            }
                        }
                        Some(JSXAttributeValue::StringLiteral(s)) if is_declared_slot => {
                            let slot_body = vec![SsrInstr::WriteStaticBytes(escape_html_bytes(
                                s.value.as_str().unwrap_or(""),
                            ))];
                            push_slot_body(name, slot_body, &mut default_slot, &mut named_slots);
                        }
                        None => {
                            named_count += 1;
                            attrs_in_order.push(ChildPropAttr::Named(
                                name,
                                Some(LoweredExpr::plain(IrExpr::ConstBool(true), IrType::Bool)),
                                a.span,
                            ));
                        }
                        Some(JSXAttributeValue::StringLiteral(s)) => {
                            named_count += 1;
                            attrs_in_order.push(ChildPropAttr::Named(
                                name,
                                Some(LoweredExpr::plain(
                                    IrExpr::ConstStr(s.value.as_str().unwrap_or("").to_owned()),
                                    IrType::Utf8Str,
                                )),
                                a.span,
                            ));
                        }
                        Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                            if let Some(e) = ec.expression.as_expression() {
                                let expected_field_ty = child_fields
                                    .and_then(|fields| {
                                        fields.iter().find(|(fname, _)| fname == &name)
                                    })
                                    .map(|(_, ty)| *ty);
                                if is_nullish_literal(unwrap_ts_wrappers(e)) {
                                    named_count += 1;
                                    attrs_in_order.push(ChildPropAttr::Named(name, None, a.span));
                                } else if let Some(val) = self.lower_prop_expr_for_boundary(
                                    e,
                                    &name,
                                    expected_field_ty,
                                    a.span,
                                    check_boundary,
                                    diagnostics,
                                ) {
                                    let val =
                                        self.synthesize_computed_if_derived(val, e.span(), out);
                                    named_count += 1;
                                    attrs_in_order.push(ChildPropAttr::Named(
                                        name,
                                        Some(val),
                                        a.span,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        ChildComponentAttrs {
            attrs_in_order,
            handler_props,
            default_slot,
            named_slots,
            spread_count,
            named_count,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_child_struct_props(
        &mut self,
        opening_span: Span,
        tag: &str,
        sid: u16,
        fields: &[(String, IrType)],
        attrs_in_order: Vec<ChildPropAttr>,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<(IrExpr, Vec<(u16, SigSlotId)>)> {
        let diags_before = diagnostics.len();
        let mut provided: HashMap<String, Option<LoweredExpr>> =
            HashMap::with_capacity(fields.len());

        for item in attrs_in_order {
            match item {
                ChildPropAttr::Spread(val, span) => {
                    if let Some(spread_fields) = self.expr_ctx.struct_fields(val.ty) {
                        let base_ref = self.expr_ctx.materialize_base(val.expr, val.ty, out);
                        for (f_idx, (fname, fty)) in spread_fields.into_iter().enumerate() {
                            if let Some((_, expected_ty)) = fields.iter().find(|(n, _)| n == &fname)
                            {
                                if self.is_prop_type_compatible(fty, *expected_ty) {
                                    provided.insert(
                                        fname,
                                        Some(LoweredExpr::plain(
                                            IrExpr::Field {
                                                base: Box::new(base_ref.clone()),
                                                field_idx: f_idx as u16,
                                                ty: fty,
                                            },
                                            fty,
                                        )),
                                    );
                                } else {
                                    self.expr_ctx.push_err(
                                        diagnostics,
                                        span,
                                        "E0304",
                                        format!(
                                            "spread prop `{fname}` on `<{tag}>` expected `{}`, got `{}`",
                                            self.ctx.schemas.display_type(*expected_ty),
                                            self.ctx.schemas.display_type(fty),
                                        ),
                                    );
                                }
                            }
                        }
                    } else {
                        self.expr_ctx.push_err(
                            diagnostics,
                            span,
                            "E0304",
                            format!(
                                "spread props on `<{tag}>` require a struct type, got `{}`",
                                self.ctx.schemas.display_type(val.ty),
                            ),
                        );
                    }
                }
                ChildPropAttr::Named(name, opt_val, span) => {
                    if let Some((_, expected_ty)) = fields.iter().find(|(fname, _)| fname == &name)
                    {
                        if let Some(ref val) = opt_val {
                            if !self.is_prop_type_compatible(val.ty, *expected_ty) {
                                self.expr_ctx.push_err(
                                    diagnostics,
                                    span,
                                    "E0304",
                                    format!(
                                        "prop `{name}` on `<{tag}>` expected `{}`, got `{}`",
                                        self.ctx.schemas.display_type(*expected_ty),
                                        self.ctx.schemas.display_type(val.ty),
                                    ),
                                );
                            }
                        } else if !matches!(expected_ty, IrType::Option(_)) {
                            self.expr_ctx.push_err(
                                diagnostics,
                                span,
                                "E0304",
                                format!(
                                    "prop `{name}` on `<{tag}>` is not nullable (expected `{}`)",
                                    self.ctx.schemas.display_type(*expected_ty),
                                ),
                            );
                        }
                        provided.insert(name, opt_val);
                    } else {
                        self.expr_ctx.push_err(
                            diagnostics,
                            span,
                            "E0304",
                            format!("unknown prop `{name}` on `<{tag}>`"),
                        );
                    }
                }
            }
        }

        for (fname, fty) in fields {
            if !matches!(fty, IrType::Option(_)) && !provided.contains_key(fname.as_str()) {
                self.expr_ctx.push_err(
                    diagnostics,
                    opening_span,
                    "E0304",
                    format!("missing required prop `{fname}` on `<{tag}>`"),
                );
            }
        }
        if diagnostics.len() > diags_before {
            return None;
        }

        let mut field_exprs = Vec::with_capacity(fields.len());
        let mut prop_signals: Vec<(u16, SigSlotId)> = Vec::new();
        for (f_idx, (fname, fty)) in fields.iter().enumerate() {
            if let Some(Some(val)) = provided.remove(fname.as_str()) {
                if let Some(sig) = val.signal {
                    prop_signals.push((f_idx as u16, sig));
                }
                field_exprs.push(self.coerce_prop_val(val, *fty));
            } else {
                field_exprs.push(IrExpr::ConstNull);
            }
        }

        Some((
            IrExpr::StructLit {
                schema_id: sid,
                fields: field_exprs,
            },
            prop_signals,
        ))
    }

    fn coerce_prop_val(&self, val: LoweredExpr, expected_ty: IrType) -> IrExpr {
        let target_ty = if let IrType::Option(inner_id) = expected_ty
            && !matches!(val.ty, IrType::Option(_))
            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
        {
            inner_ty
        } else {
            expected_ty
        };
        coerce_expr_to_type(val.expr, val.ty, target_ty)
    }

    fn is_prop_type_compatible(&self, actual: IrType, expected: IrType) -> bool {
        if let IrType::Option(inner_id) = expected
            && !matches!(actual, IrType::Option(_))
            && let Some(inner_ty) = self.ctx.schemas.resolve_type_id(inner_id)
        {
            is_type_assignable(actual, inner_ty)
        } else {
            is_type_assignable(actual, expected)
        }
    }

    fn lower_async_boundary(
        &mut self,
        el: &'a JSXElement<'a>,
        current_scope: ScopeSlotId,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut fallback_body = Vec::new();
        let mut explicit_name: Option<String> = None;

        for attr in &el.opening_element.attributes {
            match attr {
                JSXAttributeItem::Attribute(a) => {
                    let name = jsx_attr_name(&a.name);
                    if name == "name" {
                        if let Some(val) = &a.value {
                            explicit_name = extract_static_string_attr_value(val);
                        }
                    } else if name == "fallback" {
                        if let Some(val) = &a.value {
                            match val {
                                JSXAttributeValue::ExpressionContainer(ec) => {
                                    if let Some(e) = ec.expression.as_expression() {
                                        self.lower_jsx_dynamic_expr(
                                            e,
                                            None,
                                            current_scope,
                                            &mut fallback_body,
                                            diagnostics,
                                        );
                                    }
                                }
                                JSXAttributeValue::Element(fb_el) => {
                                    self.lower_jsx_element(
                                        fb_el,
                                        current_scope,
                                        false,
                                        &mut fallback_body,
                                        diagnostics,
                                    );
                                }
                                JSXAttributeValue::Fragment(fb_frag) => {
                                    self.lower_jsx_children(
                                        &fb_frag.children,
                                        current_scope,
                                        false,
                                        &mut fallback_body,
                                        diagnostics,
                                    );
                                }
                                JSXAttributeValue::StringLiteral(s) => {
                                    fallback_body.push(SsrInstr::WriteStaticBytes(
                                        escape_html_bytes(s.value.as_str().unwrap_or("")),
                                    ));
                                }
                            }
                        }
                    } else if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
                        && let Some(e) = ec.expression.as_expression()
                    {
                        self.lower_prop_expr_for_boundary(
                            e,
                            &name,
                            None,
                            a.span,
                            true,
                            diagnostics,
                        );
                    }
                }
                JSXAttributeItem::SpreadAttribute(spread) => {
                    self.lower_prop_expr_for_boundary(
                        &spread.argument,
                        "...props",
                        None,
                        spread.span,
                        true,
                        diagnostics,
                    );
                }
            }
        }

        let diags_before = diagnostics.len();
        let children = classify_jsx_children(&el.children);
        let prev_in_async = self.in_async_boundary;
        self.in_async_boundary = true;

        let mut resolved_comp: Option<u32> = None;
        let mut boundary_input_args: Vec<(String, IrExpr)> = Vec::new();
        let mut boundary_split_fields: Option<(PropFieldList, PropFieldList)> = None;

        if children.len() == 1
            && let Some(ClassifiedChild::Element(child_el)) = children.first()
        {
            if let Some(comp_idx) = self.resolve_component_element(&child_el.opening_element.name) {
                let tag = jsx_element_name(&child_el.opening_element.name);
                if has_non_empty_jsx_children(&child_el.children) {
                    self.expr_ctx.push_err_help(
                        diagnostics,
                        child_el.span,
                        "E0304",
                        format!("`<AsyncBoundary>` child `<{tag}>` cannot receive JSX children"),
                        "move child markup inside the async child component implementation",
                    );
                }

                let target = &self.ctx.components[comp_idx as usize];
                let full_fields = self
                    .expr_ctx
                    .struct_fields(target.props_type)
                    .unwrap_or_default();
                let async_input_set = target.async_input_fields.clone();

                let mut provided: HashMap<String, Option<LoweredExpr>> = HashMap::new();
                for attr in &child_el.opening_element.attributes {
                    match attr {
                        JSXAttributeItem::Attribute(a) => {
                            let name = jsx_attr_name(&a.name);
                            let expected_ty = full_fields
                                .iter()
                                .find(|(fname, _)| fname == &name)
                                .map(|(_, ty)| *ty);
                            if let Some(ref allowed) = async_input_set
                                && expected_ty.is_some()
                                && !allowed.contains(&name)
                            {
                                self.expr_ctx.push_err(
                                    diagnostics,
                                    a.span,
                                    "E0304",
                                    format!(
                                        "prop `{name}` on `<{tag}>` is loaded by the server and cannot be supplied as a JSX input prop"
                                    ),
                                );
                                continue;
                            }
                            let Some(expected) = expected_ty else {
                                if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value
                                    && let Some(e) = ec.expression.as_expression()
                                {
                                    self.lower_prop_expr_for_boundary(
                                        e,
                                        &name,
                                        None,
                                        a.span,
                                        true,
                                        diagnostics,
                                    );
                                }
                                self.expr_ctx.push_err(
                                    diagnostics,
                                    a.span,
                                    "E0304",
                                    format!("unknown prop `{name}` on `<{tag}>`"),
                                );
                                continue;
                            };
                            let lowered_opt = match &a.value {
                                None => Some(Some(LoweredExpr::plain(
                                    IrExpr::ConstBool(true),
                                    IrType::Bool,
                                ))),
                                Some(JSXAttributeValue::StringLiteral(s)) => {
                                    Some(Some(LoweredExpr::plain(
                                        IrExpr::ConstStr(s.value.as_str().unwrap_or("").to_owned()),
                                        IrType::Utf8Str,
                                    )))
                                }
                                Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                                    ec.expression.as_expression().and_then(|e| {
                                        if is_nullish_literal(unwrap_ts_wrappers(e)) {
                                            Some(None)
                                        } else {
                                            self.lower_prop_expr_for_boundary(
                                                e,
                                                &name,
                                                Some(expected),
                                                a.span,
                                                true,
                                                diagnostics,
                                            )
                                            .map(Some)
                                        }
                                    })
                                }
                                _ => None,
                            };
                            if let Some(opt_val) = lowered_opt {
                                match &opt_val {
                                    Some(val)
                                        if !self.is_prop_type_compatible(val.ty, expected) =>
                                    {
                                        self.expr_ctx.push_err(
                                            diagnostics,
                                            a.span,
                                            "E0304",
                                            format!(
                                                "prop `{name}` on `<{tag}>` expected `{}`, got `{}`",
                                                self.ctx.schemas.display_type(expected),
                                                self.ctx.schemas.display_type(val.ty)
                                            ),
                                        );
                                    }
                                    None if !matches!(expected, IrType::Option(_)) => {
                                        self.expr_ctx.push_err(
                                            diagnostics,
                                            a.span,
                                            "E0304",
                                            format!(
                                                "prop `{name}` on `<{tag}>` is not nullable (expected `{}`)",
                                                self.ctx.schemas.display_type(expected)
                                            ),
                                        );
                                    }
                                    _ => {}
                                }
                                provided.insert(name, opt_val);
                            }
                        }
                        JSXAttributeItem::SpreadAttribute(spread) => {
                            if let Some(val) = self.lower_prop_expr_for_boundary(
                                &spread.argument,
                                "...props",
                                None,
                                spread.span,
                                true,
                                diagnostics,
                            ) {
                                if let Some(spread_fields) = self.expr_ctx.struct_fields(val.ty) {
                                    let base_ref =
                                        self.expr_ctx.materialize_base(val.expr, val.ty, out);
                                    for (f_idx, (fname, fty)) in
                                        spread_fields.into_iter().enumerate()
                                    {
                                        let Some((_, expected)) =
                                            full_fields.iter().find(|(n, _)| n == &fname)
                                        else {
                                            continue;
                                        };
                                        if let Some(ref allowed) = async_input_set
                                            && !allowed.contains(&fname)
                                        {
                                            self.expr_ctx.push_err(
                                                diagnostics,
                                                spread.span,
                                                "E0304",
                                                format!(
                                                    "spread prop `{fname}` on `<{tag}>` is loaded by the server and cannot be supplied as a JSX input prop"
                                                ),
                                            );
                                            continue;
                                        }
                                        if self.is_prop_type_compatible(fty, *expected) {
                                            provided.insert(
                                                fname,
                                                Some(LoweredExpr::plain(
                                                    IrExpr::Field {
                                                        base: Box::new(base_ref.clone()),
                                                        field_idx: f_idx as u16,
                                                        ty: fty,
                                                    },
                                                    fty,
                                                )),
                                            );
                                        } else {
                                            self.expr_ctx.push_err(
                                                diagnostics,
                                                spread.span,
                                                "E0304",
                                                format!(
                                                    "spread prop `{fname}` on `<{tag}>` expected `{}`, got `{}`",
                                                    self.ctx.schemas.display_type(*expected),
                                                    self.ctx.schemas.display_type(fty)
                                                ),
                                            );
                                        }
                                    }
                                } else {
                                    self.expr_ctx.push_err(
                                        diagnostics,
                                        spread.span,
                                        "E0304",
                                        format!(
                                            "spread props on `<{tag}>` require a struct type, got `{}`",
                                            self.ctx.schemas.display_type(val.ty)
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }

                if let Some(ref allowed) = async_input_set {
                    for (fname, fty) in &full_fields {
                        if allowed.contains(fname)
                            && !matches!(fty, IrType::Option(_))
                            && !provided.contains_key(fname.as_str())
                        {
                            self.expr_ctx.push_err(
                                diagnostics,
                                child_el.opening_element.span,
                                "E0304",
                                format!("missing required input prop `{fname}` on `<{tag}>`"),
                            );
                        }
                    }
                }

                let has_input_schema = match &async_input_set {
                    Some(allowed) => !allowed.is_empty(),
                    None => !provided.is_empty(),
                };

                if diagnostics.len() == diags_before && has_input_schema {
                    let mut input_fields = Vec::new();
                    let mut loaded_fields = Vec::new();
                    for (fname, fty) in &full_fields {
                        let is_input = match &async_input_set {
                            Some(allowed) => allowed.contains(fname),
                            None => provided.contains_key(fname.as_str()),
                        };
                        if is_input {
                            input_fields.push((fname.clone(), *fty));
                            let arg_expr = if let Some(Some(val)) = provided.remove(fname.as_str())
                            {
                                self.coerce_prop_val(val, *fty)
                            } else {
                                IrExpr::ConstNull
                            };
                            boundary_input_args.push((fname.clone(), arg_expr));
                        } else {
                            loaded_fields.push((fname.clone(), *fty));
                        }
                    }
                    boundary_split_fields = Some((input_fields, loaded_fields));
                }

                resolved_comp = Some(comp_idx);
            } else {
                self.expr_ctx.push_err_help(
                    diagnostics,
                    child_el.span,
                    "E0304",
                    "`<AsyncBoundary>` must wrap a single child component directly",
                    "move wrapper HTML outside `<AsyncBoundary>` or inside the async child component",
                );
            }
        } else if children.is_empty() {
            self.expr_ctx.push_err_help(
                diagnostics,
                el.span,
                "E0304",
                "`<AsyncBoundary>` must wrap a component child",
                "extract the async subtree into a `Component<Props>` and render `<AsyncChild />` inside `<AsyncBoundary>`",
            );
        } else {
            self.expr_ctx.push_err_help(
                diagnostics,
                el.span,
                "E0304",
                "`<AsyncBoundary>` must contain exactly one component child without wrapper markup or siblings",
                "move wrapper markup and siblings outside `<AsyncBoundary>` or inside the async child component",
            );
        }

        self.in_async_boundary = prev_in_async;

        let slot_id = self.emit.next_async_slot;
        self.emit.next_async_slot = self.emit.next_async_slot.saturating_add(1);
        let task_id = self.emit.next_async_task;
        self.emit.next_async_task = self.emit.next_async_task.saturating_add(1);

        if let Some(component_idx) = resolved_comp {
            let target = &self.ctx.components[component_idx as usize];
            let task_name = explicit_name.unwrap_or_else(|| target.name.clone());
            if let Some((input_fields, loaded_fields)) = boundary_split_fields {
                self.emit
                    .async_task_splits
                    .push((task_id, input_fields, loaded_fields));
            }
            self.emit.async_tasks.push(IrAsyncTask {
                task_id,
                slot_id,
                name: task_name,
                component_idx,
                props_type: target.props_type,
                input_props_type: None,
                loaded_props_type: None,
                events: Vec::new(),
            });
        }

        out.push(SsrInstr::RenderAsyncBoundary {
            slot_id,
            fallback_body,
            task_id,
            input_args: boundary_input_args,
        });
    }

    fn lower_form_element(
        &mut self,
        el: &'a JSXElement<'a>,
        current_scope: ScopeSlotId,
        is_root: bool,
        out: &mut Vec<SsrInstr>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut action_expr: Option<&'a Expression<'a>> = None;
        let mut action_attr_span = el.opening_element.span;
        let mut static_action_url: Option<String> = None;
        let mut has_explicit_method = false;
        let mut reset_mode = FormResetMode::Never;
        let mut on_success_expr: Option<&'a Expression<'a>> = None;
        let mut on_error_expr: Option<&'a Expression<'a>> = None;
        let mut user_submit_spans: Vec<Span> = Vec::new();

        for attr in &el.opening_element.attributes {
            let JSXAttributeItem::Attribute(a) = attr else {
                continue;
            };
            let name = jsx_attr_name(&a.name);
            match name.as_str() {
                "action" => {
                    action_attr_span = a.span;
                    match &a.value {
                        Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                            action_expr = ec.expression.as_expression();
                        }
                        Some(JSXAttributeValue::StringLiteral(s)) => {
                            static_action_url = Some(s.value.as_str().unwrap_or("").to_owned());
                        }
                        _ => {}
                    }
                }
                "method" => {
                    has_explicit_method = true;
                }
                "resetOnSuccess" => match &a.value {
                    None => reset_mode = FormResetMode::Always,
                    Some(JSXAttributeValue::ExpressionContainer(ec)) => {
                        if let Some(e) = ec.expression.as_expression() {
                            match unwrap_ts_wrappers(e) {
                                Expression::BooleanLiteral(b) => {
                                    reset_mode = if b.value {
                                        FormResetMode::Always
                                    } else {
                                        FormResetMode::Never
                                    };
                                }
                                _ => reset_mode = FormResetMode::Dynamic(e.span()),
                            }
                        }
                    }
                    _ => {}
                },
                "onSuccess$" | "onSuccess" => {
                    if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value {
                        on_success_expr = ec.expression.as_expression();
                    }
                }
                "onError$" | "onError" => {
                    if let Some(JSXAttributeValue::ExpressionContainer(ec)) = &a.value {
                        on_error_expr = ec.expression.as_expression();
                    }
                }
                _ if is_form_submit_prop(&name) => {
                    user_submit_spans.push(a.span);
                }
                _ => {}
            }
        }

        let mut initial_attrs: Vec<PreparedAttr> = Vec::new();
        let mut skip_form_submit = false;
        if !has_explicit_method {
            initial_attrs.push(PreparedAttr::Static {
                name: "method".to_owned(),
                value: Some("post".to_owned()),
            });
        }

        if let Some(act_expr) = action_expr {
            if let Some(rpc_idx) = self.resolve_form_rpc_index(act_expr) {
                skip_form_submit = true;
                let rpc = &self.ctx.rpcs[rpc_idx];
                let rpc_id = rpc.rpc_id;
                let has_params = !rpc.params.is_empty();
                if !crate::ts_client::can_decode_form_data(
                    &rpc.params,
                    |tid| self.ctx.schemas.resolve_type_id(tid),
                    |sid| self.ctx.schemas.get_struct(sid),
                ) {
                    self.expr_ctx.push_err_help(
                        diagnostics,
                        action_attr_span,
                        "E0304",
                        format!(
                            "`<Form>` `action` RPC `{}` has parameters that cannot be decoded from `FormData`",
                            rpc.name
                        ),
                        "use scalar, optional scalar, scalar list, or flat struct parameters for `<Form action={...}>` RPCs",
                    );
                }
                for submit_span in &user_submit_spans {
                    self.expr_ctx.push_err_help(
                        diagnostics,
                        *submit_span,
                        "E0304",
                        "`<Form action={rpcFn}>` manages form submission automatically and does not accept `onSubmit$`",
                        "use `onSuccess$` or `onError$` to handle the RPC result",
                    );
                }
                initial_attrs.push(PreparedAttr::Static {
                    name: "action".to_owned(),
                    value: Some(format!("/_kv/rpc?id={rpc_id:08x}")),
                });
                let (chunk_sym, uses_mount_scope, nested_captures) = self.synthesize_form_handler(
                    act_expr,
                    has_params,
                    reset_mode,
                    on_success_expr,
                    on_error_expr,
                );
                let action_scope = self.encode_nested_scope(current_scope, &nested_captures, out);
                initial_attrs.push(PreparedAttr::Event(PreparedEvent {
                    event: "submit".to_owned(),
                    chunk_sym,
                    scope: action_scope,
                    uses_mount_scope,
                    modifiers: 0x01,
                }));
            } else {
                self.expr_ctx.push_err_help(
                    diagnostics,
                    action_attr_span,
                    "E0304",
                    "`<Form>` `action` must reference a discovered Kelva RPC action function",
                    "import the generated RPC function from `rpc.gen.ts` and pass `action={myAction}`",
                );
            }
        } else if let Some(url) = static_action_url {
            initial_attrs.push(PreparedAttr::Static {
                name: "action".to_owned(),
                value: Some(url),
            });
        } else {
            self.expr_ctx.push_err(
                diagnostics,
                action_attr_span,
                "E0304",
                "`<Form>` requires an `action={rpcFn}` prop",
            );
        }

        self.lower_html_element(
            "form",
            el,
            HtmlElementExtra {
                initial_attrs,
                skip_form_props: true,
                skip_form_submit,
                ..HtmlElementExtra::plain(is_root)
            },
            current_scope,
            out,
            diagnostics,
        );
    }

    fn resolve_form_rpc_index(&self, expr: &'a Expression<'a>) -> Option<usize> {
        let candidate_name = match unwrap_ts_wrappers(expr) {
            Expression::Identifier(id) => {
                let local = id.name.as_str();
                self.expr_ctx
                    .module
                    .value_imports
                    .iter()
                    .find(|imp| imp.manifest.local == local)
                    .map_or(local, |imp| {
                        if imp.manifest.is_default || imp.manifest.is_namespace {
                            imp.manifest.local.as_str()
                        } else {
                            imp.manifest.imported.as_str()
                        }
                    })
            }
            Expression::StaticMemberExpression(mem) => mem.property.name.as_str(),
            _ => return None,
        };
        self.ctx.rpcs.iter().position(|rpc| {
            rpc.name == candidate_name
                || crate::ts_client::to_camel_case(&rpc.name) == candidate_name
        })
    }

    fn unwrap_form_callback_span(&self, expr: &'a Expression<'a>) -> Span {
        match unwrap_parens(expr) {
            Expression::Identifier(id) => {
                if let Some(sym) = self.expr_ctx.resolve_ident_symbol(id)
                    && let Some(info) = self.lazy_handlers.get(&sym)
                {
                    return info.span;
                }
            }
            Expression::CallExpression(call) => {
                if let Some(KelvaCallKind::Lazy(_)) =
                    classify_kelva_call(self.expr_ctx.module, expr)
                    && let Some(arg) = call.arguments.first().and_then(Argument::as_expression)
                {
                    return arg.span();
                }
            }
            _ => {}
        }
        expr.span()
    }

    fn synthesize_form_handler(
        &mut self,
        action_expr: &'a Expression<'a>,
        has_params: bool,
        reset_mode: FormResetMode,
        on_success_expr: Option<&'a Expression<'a>>,
        on_error_expr: Option<&'a Expression<'a>>,
    ) -> (String, bool, Vec<NestedScopeVar>) {
        let src = self.expr_ctx.src.source;
        let action_span = action_expr.span();
        let mut spans = vec![action_span];
        if let FormResetMode::Dynamic(r_span) = reset_mode {
            spans.push(r_span);
        }
        let on_success_span = on_success_expr.map(|e| self.unwrap_form_callback_span(e));
        if let Some(s_span) = on_success_span {
            spans.push(s_span);
        }
        let on_error_span = on_error_expr.map(|e| self.unwrap_form_callback_span(e));
        if let Some(e_span) = on_error_span {
            spans.push(e_span);
        }

        let mut captured_signals_set = BTreeSet::new();
        let mut captured_locals_set = BTreeSet::new();
        let mut uses_mount_scope = false;
        let mut nested_captures: Vec<NestedScopeVar> = Vec::new();
        let mut imports = Vec::new();
        let mut seen_imports = HashSet::new();
        let mut module_decls_map: BTreeMap<u32, kelvac_ir::ManifestModuleDecl> = BTreeMap::new();
        let mut uses_kbp_runtime = false;

        for &sp in &spans {
            let caps = self.classify_captures(sp);
            captured_signals_set.extend(caps.captured_signals);
            captured_locals_set.extend(caps.captured_locals);
            uses_mount_scope |= caps.uses_mount_scope;
            for nv in caps.nested_captures {
                if !nested_captures.iter().any(|e| e.symbol_id == nv.symbol_id) {
                    nested_captures.push(nv);
                }
            }
            let (imps, decls) = collect_chunk_deps(self.expr_ctx.module, src, sp);
            for imp in imps {
                if seen_imports.insert((imp.local.clone(), imp.source.clone())) {
                    imports.push(imp);
                }
            }
            for d in decls {
                module_decls_map.entry(d.span_start).or_insert(d);
            }
            uses_kbp_runtime |= detect_kbp_runtime_usage(src, sp, &[]);
        }

        let captured_signals: Vec<u16> = captured_signals_set.into_iter().collect();
        if !captured_signals.is_empty() {
            uses_kbp_runtime = true;
        }
        let captured_locals: Vec<String> = captured_locals_set.into_iter().collect();

        let fn_code = src
            .get(action_span.start as usize..action_span.end as usize)
            .unwrap_or("undefined");
        let reset_stmt = match reset_mode {
            FormResetMode::Never => String::new(),
            FormResetMode::Always => "\t\t\tif (__seq === __st.seq) __form.reset();\n".to_owned(),
            FormResetMode::Dynamic(r_span) => {
                let r_code = src
                    .get(r_span.start as usize..r_span.end as usize)
                    .unwrap_or("false");
                format!("\t\t\tif (__seq === __st.seq && ({r_code})) __form.reset();\n")
            }
        };
        let success_stmt = on_success_span.map_or_else(String::new, |s_span| {
            let s_code = src
                .get(s_span.start as usize..s_span.end as usize)
                .unwrap_or("undefined");
            format!(
                "\t\t\tawait (({s_code}) as (__r: unknown, __f: HTMLFormElement) => unknown)(__res, __form);\n"
            )
        });
        let error_stmt = on_error_span.map_or_else(
            || "\t\t\tthrow __err;\n".to_owned(),
            |e_span| {
                let e_code = src
                    .get(e_span.start as usize..e_span.end as usize)
                    .unwrap_or("undefined");
                format!(
                    "\t\t\tif (__seq === __st.seq) await (({e_code}) as (__e: unknown, __f: HTMLFormElement) => unknown)(__err, __form);\n"
                )
            },
        );

        let args_stmt = if has_params {
            "\t\t\tif (typeof __act.decodeFormData !== 'function') throw new Error('Form RPC action is missing decodeFormData');\n\t\t\tconst __args = __act.decodeFormData(__fd);\n"
        } else {
            "\t\t\tconst __args = typeof __act.decodeFormData === 'function' ? __act.decodeFormData(__fd) : [];\n"
        };

        let success_block = if success_stmt.is_empty() {
            String::new()
        } else {
            format!("\t\tif (__ok && __seq === __st.seq) {{\n{success_stmt}\t\t}}\n")
        };

        let code = format!(
            "async (__ev: Event, __ctx: {{ readonly el: Element }}) => {{\n\t__ev.preventDefault();\n\tconst __form = (__ctx?.el ?? __ev.currentTarget ?? __ev.target) as HTMLFormElement & {{ __kvForm?: {{ inflight: number; seq: number }} }};\n\tconst __st = (__form.__kvForm ??= {{ inflight: 0, seq: 0 }});\n\t__st.seq += 1;\n\tconst __seq = __st.seq;\n\t__st.inflight += 1;\n\t__form.setAttribute('data-kv-pending', '');\n\ttry {{\n\t\tlet __ok = false;\n\t\tlet __res: unknown;\n\t\ttry {{\n\t\t\tconst __fd = new FormData(__form, (__ev as SubmitEvent).submitter);\n\t\t\tconst __act = ({fn_code}) as unknown as ((...a: unknown[]) => Promise<unknown>) & {{ decodeFormData?: (fd: FormData) => unknown[] }};\n{args_stmt}\t\t\t__res = await __act(...__args);\n\t\t\t__ok = true;\n{reset_stmt}\t\t}} catch (__err) {{\n{error_stmt}\t\t}}\n{success_block}\t}} finally {{\n\t\t__st.inflight -= 1;\n\t\tif (__st.inflight === 0) __form.removeAttribute('data-kv-pending');\n\t}}\n}}"
        );

        let chunk_sym = self.push_chunk(
            ClientChunkKind::LazyHandler,
            action_span,
            captured_signals,
            captured_locals,
            imports,
            module_decls_map.into_values().collect(),
            uses_mount_scope,
            true,
            uses_kbp_runtime,
            Some(code),
        );

        (chunk_sym, uses_mount_scope, nested_captures)
    }

    fn is_variable_jsx_element(&self, el: &JSXElement<'_>) -> bool {
        if matches!(el.opening_element.name, JSXElementName::MemberExpression(_)) {
            return true;
        }
        let tag = jsx_element_name(&el.opening_element.name);
        if !is_component_tag(&tag) {
            return false;
        }
        let canonical = self.expr_ctx.module.kelva_symbol(&tag).unwrap_or(&tag);
        if canonical == "AsyncBoundary" || self.is_kelva_builtin(&tag, canonical, "Slot") {
            return true;
        }
        if self.is_kelva_builtin(&tag, canonical, "Link")
            || self.is_kelva_builtin(&tag, canonical, "Form")
        {
            return false;
        }
        if self.lookup_component(&tag).is_some() {
            return true;
        }
        self.resolve_dynamic_tag_expr(&el.opening_element.name)
            .is_none()
    }
}

fn to_bool_expr(expr: IrExpr, ty: IrType) -> IrExpr {
    if ty == IrType::Bool {
        expr
    } else {
        IrExpr::ToBool(Box::new(expr))
    }
}

fn coerce_lowered_bool(val: &mut LoweredExpr) {
    if val.ty != IrType::Bool {
        val.expr = IrExpr::ToBool(Box::new(std::mem::replace(
            &mut val.expr,
            IrExpr::ConstNull,
        )));
        val.ty = IrType::Bool;
        val.signal = None;
    }
}

fn emit_idx_increment(idx_local: Option<kelvac_ir::LocalId>, out: &mut Vec<SsrInstr>) {
    if let Some(idx_id) = idx_local {
        out.push(SsrInstr::Assign {
            dst: idx_id,
            expr: IrExpr::BinOp {
                op: BinOpKind::Add,
                lhs: Box::new(IrExpr::Local(idx_id)),
                rhs: Box::new(IrExpr::ConstI32(1)),
                ty: IrType::I32,
            },
        });
    }
}

fn push_slot_body(
    name: String,
    slot_body: Vec<SsrInstr>,
    default_slot: &mut Option<Vec<SsrInstr>>,
    named_slots: &mut Vec<(String, Vec<SsrInstr>)>,
) {
    if name == "children" {
        *default_slot = Some(slot_body);
    } else {
        named_slots.push((name, slot_body));
    }
}

enum MatchedSlot {
    Default,
    Named(String),
}

enum ChildPropAttr {
    Spread(LoweredExpr, Span),
    Named(String, Option<LoweredExpr>, Span),
}

struct ChildComponentAttrs {
    attrs_in_order: Vec<ChildPropAttr>,
    handler_props: Vec<IrHandlerProp>,
    default_slot: Option<Vec<SsrInstr>>,
    named_slots: Vec<(String, Vec<SsrInstr>)>,
    spread_count: usize,
    named_count: usize,
}

pub(super) struct PreparedEvent {
    pub(super) event: String,
    pub(super) chunk_sym: String,
    pub(super) scope: ScopeSlotId,
    pub(super) uses_mount_scope: bool,
    pub(super) modifiers: u8,
}

pub(super) enum PreparedAttr {
    Static {
        name: String,
        value: Option<String>,
    },
    Dynamic {
        name: String,
        val: LoweredExpr,
        kind: AttrBindKind,
    },
    Event(PreparedEvent),
    ForwardedEvent {
        event: String,
        prop_name: String,
        modifiers: u8,
    },
    DynamicMap(IrExpr),
}

fn direct_prop_field_idx(expr: &IrExpr) -> Option<u16> {
    match expr {
        IrExpr::Field {
            base, field_idx, ..
        } if matches!(**base, IrExpr::Props) => Some(*field_idx),
        _ => None,
    }
}

enum ClassifiedChild<'a> {
    Text(String),
    Expr(&'a Expression<'a>),
    Element(&'a JSXElement<'a>),
    Fragment(&'a JSXFragment<'a>),
    Spread(&'a Expression<'a>),
}

enum TextRunSegment {
    Static(String),
    Dynamic(LoweredExpr, Span),
}

enum PlannedChildItem<'a> {
    TextRun(Vec<TextRunSegment>),
    TrustedHtml(LoweredExpr),
    Element(&'a JSXElement<'a>),
    Fragment(&'a JSXFragment<'a>),
    StructuralExpr(&'a Expression<'a>),
    Spread(&'a Expression<'a>),
}

struct ChildPlan<'a> {
    items: Vec<PlannedChildItem<'a>>,
    needs_parent_node: bool,
    is_single_text_full: bool,
}

fn has_non_empty_jsx_children(children: &[JSXChild<'_>]) -> bool {
    children.iter().any(|child| match child {
        JSXChild::Text(t) => !normalize_jsx_text(t.value.as_str()).is_empty(),
        JSXChild::ExpressionContainer(ec) => {
            !matches!(ec.expression, JSXExpression::EmptyExpression(_))
                && ec.expression.as_expression().is_some()
        }
        JSXChild::Element(_) | JSXChild::Fragment(_) | JSXChild::Spread(_) => true,
    })
}

fn classify_jsx_children<'a>(children: &'a [JSXChild<'a>]) -> Vec<ClassifiedChild<'a>> {
    let mut out = Vec::new();
    for child in children {
        match child {
            JSXChild::Text(t) => {
                let norm = normalize_jsx_text(t.value.as_str());
                if !norm.is_empty() {
                    out.push(ClassifiedChild::Text(norm));
                }
            }
            JSXChild::ExpressionContainer(ec) => {
                if !matches!(ec.expression, JSXExpression::EmptyExpression(_))
                    && let Some(e) = ec.expression.as_expression()
                {
                    out.push(ClassifiedChild::Expr(e));
                }
            }
            JSXChild::Element(el) => out.push(ClassifiedChild::Element(el)),
            JSXChild::Fragment(frag) => out.push(ClassifiedChild::Fragment(frag)),
            JSXChild::Spread(spread) => out.push(ClassifiedChild::Spread(&spread.expression)),
        }
    }
    out
}

fn is_jsx_hidden_literal(expr: &Expression<'_>) -> bool {
    match unwrap_ts_wrappers(expr) {
        Expression::NullLiteral(_) | Expression::BooleanLiteral(_) => true,
        Expression::Identifier(id) if id.name.as_str() == "undefined" => true,
        _ => false,
    }
}

fn contains_jsx_or_map(expr: &Expression<'_>) -> bool {
    match unwrap_ts_wrappers(expr) {
        Expression::JSXElement(_) | Expression::JSXFragment(_) => true,
        Expression::ConditionalExpression(c) => {
            contains_jsx_or_map(&c.consequent) || contains_jsx_or_map(&c.alternate)
        }
        Expression::LogicalExpression(l) => {
            contains_jsx_or_map(&l.left) || contains_jsx_or_map(&l.right)
        }
        Expression::CallExpression(call) => {
            matches!(
                unwrap_parens(&call.callee),
                Expression::StaticMemberExpression(m) if m.property.name.as_str() == "map"
            )
        }
        _ => false,
    }
}

fn is_structural_jsx_expr(expr: &Expression<'_>) -> bool {
    match unwrap_parens(expr) {
        Expression::LogicalExpression(l)
            if l.operator == LogicalOperator::And
                || (l.operator == LogicalOperator::Or && is_structural_jsx_expr(&l.right)) =>
        {
            true
        }
        Expression::ConditionalExpression(c) => {
            contains_jsx_or_map(&c.consequent)
                || contains_jsx_or_map(&c.alternate)
                || is_jsx_hidden_literal(&c.consequent)
                || is_jsx_hidden_literal(&c.alternate)
        }
        Expression::JSXElement(_) | Expression::JSXFragment(_) => true,
        Expression::CallExpression(call) => {
            matches!(
                unwrap_parens(&call.callee),
                Expression::StaticMemberExpression(m) if m.property.name.as_str() == "map"
            )
        }
        _ => false,
    }
}

fn expr_uses_signal_for_structural(ctx: &ExprLowerCtx<'_, '_>, expr: &Expression<'_>) -> bool {
    let span = expr.span();
    ctx.signals
        .values()
        .any(|sig| symbol_referenced_in_span(&ctx.module.semantic, sig.symbol_id, span))
        || ctx
            .stores
            .keys()
            .any(|&sym| symbol_referenced_in_span(&ctx.module.semantic, sym, span))
}

fn emit_value_write(val: &LoweredExpr, out: &mut Vec<SsrInstr>) {
    match val.ty {
        IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 => {
            out.push(SsrInstr::WriteNumber {
                expr: val.expr.clone(),
                ty: val.ty,
            });
        }
        IrType::TrustedHtml => {
            out.push(SsrInstr::WriteTrustedHtml(val.expr.clone()));
        }
        _ => {
            out.push(SsrInstr::WriteEscapedText {
                expr: val.expr.clone(),
                utf16_len_dst: None,
            });
        }
    }
}

struct CallbackParamsInfo<'a> {
    item_pat: Option<&'a BindingPattern<'a>>,
    index_param: Option<(SymbolId, String)>,
    body_expr: Option<&'a Expression<'a>>,
}

fn extract_callback_params_and_expr<'a>(cb: &'a Expression<'a>) -> CallbackParamsInfo<'a> {
    let params = match unwrap_parens(cb) {
        Expression::ArrowFunctionExpression(arrow) => Some(&arrow.params),
        Expression::FunctionExpression(func) => Some(&func.params),
        _ => None,
    };
    let Some(params) = params else {
        return CallbackParamsInfo {
            item_pat: None,
            index_param: None,
            body_expr: None,
        };
    };
    let item_pat = params.items.first().map(|p| &p.pattern);
    let index_param = params.items.get(1).and_then(|p| match &p.pattern {
        BindingPattern::BindingIdentifier(id) => {
            id.symbol_id.get().map(|s| (s, id.name.as_str().to_owned()))
        }
        _ => None,
    });
    CallbackParamsInfo {
        item_pat,
        index_param,
        body_expr: extract_fn_return_expr(cb),
    }
}

fn jsx_element_name(name: &JSXElementName<'_>) -> String {
    match name {
        JSXElementName::Identifier(id) => id.name.as_str().to_owned(),
        JSXElementName::IdentifierReference(id) => id.name.as_str().to_owned(),
        JSXElementName::NamespacedName(ns) => {
            format!("{}:{}", ns.namespace.name, ns.name.name)
        }
        JSXElementName::MemberExpression(mem) => format_jsx_member_expr(mem),
        JSXElementName::ThisExpression(_) => "this".to_owned(),
    }
}

fn format_jsx_member_expr(mem: &oxc_ast::ast::JSXMemberExpression<'_>) -> String {
    let obj = match &mem.object {
        oxc_ast::ast::JSXMemberExpressionObject::IdentifierReference(id) => {
            id.name.as_str().to_owned()
        }
        oxc_ast::ast::JSXMemberExpressionObject::MemberExpression(inner) => {
            format_jsx_member_expr(inner)
        }
        oxc_ast::ast::JSXMemberExpressionObject::ThisExpression(_) => "this".to_owned(),
    };
    format!("{obj}.{}", mem.property.name)
}

pub(super) fn jsx_attr_name(name: &JSXAttributeName<'_>) -> String {
    match name {
        JSXAttributeName::Identifier(id) => id.name.as_str().to_owned(),
        JSXAttributeName::NamespacedName(ns) => {
            format!("{}:{}", ns.namespace.name, ns.name.name)
        }
    }
}

#[derive(Clone, Copy)]
enum FormResetMode {
    Never,
    Always,
    Dynamic(Span),
}

fn is_form_special_prop(name: &str) -> bool {
    matches!(
        name,
        "action" | "resetOnSuccess" | "onSuccess$" | "onSuccess" | "onError$" | "onError"
    )
}

fn is_form_submit_prop(name: &str) -> bool {
    name.starts_with("onSubmit$")
}

pub(super) fn parse_event_attr_with_modifiers(name: &str) -> Result<Option<(String, u8)>, String> {
    let Some(after_on) = name.strip_prefix("on") else {
        return Ok(None);
    };
    if !after_on
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_uppercase)
    {
        return Ok(None);
    }
    let Some((event_raw, suffix)) = after_on.split_once('$') else {
        return Ok(None);
    };
    if event_raw.is_empty() {
        return Ok(None);
    }
    let event = event_raw.to_ascii_lowercase();
    if suffix.is_empty() {
        return Ok(Some((event, 0)));
    }
    let mut mods = 0u8;
    for part in suffix.split('$') {
        match part {
            "prevent" => mods |= 0x01,
            "stop" => mods |= 0x02,
            "self" => mods |= 0x04,
            other => return Err(other.to_owned()),
        }
    }
    Ok(Some((event, mods)))
}

pub(super) fn parse_event_attr_name(name: &str) -> Option<String> {
    parse_event_attr_with_modifiers(name)
        .ok()
        .flatten()
        .map(|(ev, _)| ev)
}

fn is_component_tag(tag: &str) -> bool {
    tag.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn is_link_prop(name: &str) -> bool {
    name == ATTR_LINK
        || matches!(
            name,
            "to" | "href" | "params" | "search" | "prefetch" | "activeClass" | "exact" | "replace"
        )
}

fn is_boolean_html_attr(attr: &str) -> bool {
    matches!(
        attr,
        "disabled"
            | "checked"
            | "selected"
            | "readonly"
            | "readOnly"
            | "required"
            | "hidden"
            | "open"
            | "multiple"
            | "novalidate"
            | "noValidate"
            | "autofocus"
            | "autoFocus"
            | "controls"
            | "loop"
            | "muted"
            | "playsinline"
            | "defer"
            | "async"
    )
}

fn camel_to_kebab(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    for ch in input.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn normalize_jsx_text(raw: &str) -> String {
    if !raw.contains('\n') && !raw.contains('\r') {
        return decode_jsx_entities(raw);
    }
    let lines: Vec<&str> = raw.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);
    let mut out = String::new();

    for (idx, line) in lines.iter().enumerate() {
        let mut trimmed = line.trim_end_matches('\r');
        if idx > 0 {
            trimmed = trimmed.trim_start_matches([' ', '\t']);
        }
        if idx < last_idx {
            trimmed = trimmed.trim_end_matches([' ', '\t']);
        }
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    }

    decode_jsx_entities(&out)
}

fn decode_jsx_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = bytes[i + 1..].iter().position(|&b| b == b';')
            && semi_rel > 0
            && semi_rel <= 16
        {
            let entity = &s[i + 1..i + 1 + semi_rel];
            if let Some(decoded) = decode_html_entity(entity) {
                out.push(decoded);
                i += semi_rel + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_html_entity(entity: &str) -> Option<char> {
    if let Some(rest) = entity.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            rest.parse::<u32>().ok()?
        };
        return char::from_u32(code);
    }
    match entity {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        "ensp" => Some('\u{2002}'),
        "emsp" => Some('\u{2003}'),
        "thinsp" => Some('\u{2009}'),
        "ndash" => Some('\u{2013}'),
        "mdash" => Some('\u{2014}'),
        "hellip" => Some('\u{2026}'),
        "middot" => Some('\u{00B7}'),
        "bull" => Some('\u{2022}'),
        "copy" => Some('\u{00A9}'),
        "reg" => Some('\u{00AE}'),
        "trade" => Some('\u{2122}'),
        "sect" => Some('\u{00A7}'),
        "deg" => Some('\u{00B0}'),
        "plusmn" => Some('\u{00B1}'),
        "times" => Some('\u{00D7}'),
        "divide" => Some('\u{00F7}'),
        "laquo" => Some('\u{00AB}'),
        "raquo" => Some('\u{00BB}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201C}'),
        "rdquo" => Some('\u{201D}'),
        "larr" => Some('\u{2190}'),
        "uarr" => Some('\u{2191}'),
        "rarr" => Some('\u{2192}'),
        "darr" => Some('\u{2193}'),
        "harr" => Some('\u{2194}'),
        "lArr" => Some('\u{21D0}'),
        "rArr" => Some('\u{21D2}'),
        "hArr" => Some('\u{21D4}'),
        "le" => Some('\u{2264}'),
        "ge" => Some('\u{2265}'),
        "ne" => Some('\u{2260}'),
        "approx" => Some('\u{2248}'),
        "infin" => Some('\u{221E}'),
        "minus" => Some('\u{2212}'),
        _ => None,
    }
}
