use oxc_ast::ast::{
    BindingPattern, Declaration, ExportDefaultDeclarationKind, Expression, FormalParameters,
    Statement, TSType, VariableDeclarationKind, VariableDeclarator,
};
use oxc_semantic::SymbolId;
use oxc_span::{GetSpan, Span};

use kelva_kbp::compute_rpc_id;
use kelvac_ir::{IrParam, IrRpcEndpoint, IrType, LocalId, PureFnId};

use crate::diag::FrontendDiagnostic;
use crate::graph::{ModuleId, ModuleSource, ParsedModule};
use crate::schema::{pascal_case, type_name_ident, unwrap_export_decl};
use crate::verify::has_pure_annotation;

use super::{
    CompFnAst, DiscoveredComponent, LowerGraphCtx, ModuleConstEntry, PureFnEntry, unwrap_parens,
};

impl<'a> LowerGraphCtx<'a> {
    pub(super) fn extract_rpc_endpoints(
        &mut self,
        module: &'a ParsedModule<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        for stmt in &module.program.body {
            let Statement::ExportDeclaration(export) = stmt else {
                continue;
            };
            match &export.declaration {
                Declaration::FunctionDeclaration(func) => {
                    if !func.r#async {
                        continue;
                    }
                    let Some(id) = &func.id else {
                        continue;
                    };
                    self.register_rpc(
                        module.id,
                        id.name.as_str(),
                        &func.params,
                        func.return_type.as_deref().map(|r| &r.type_annotation),
                        func.span,
                        diagnostics,
                    );
                }
                Declaration::VariableDeclaration(var_decl) => {
                    for d in &var_decl.declarations {
                        let BindingPattern::BindingIdentifier(id) = &d.id else {
                            continue;
                        };
                        let Some(init) = &d.init else {
                            continue;
                        };
                        match unwrap_parens(init) {
                            Expression::ArrowFunctionExpression(arrow) if arrow.r#async => {
                                self.register_rpc(
                                    module.id,
                                    id.name.as_str(),
                                    &arrow.params,
                                    arrow.return_type.as_deref().map(|r| &r.type_annotation),
                                    arrow.span,
                                    diagnostics,
                                );
                            }
                            Expression::FunctionExpression(func) if func.r#async => {
                                self.register_rpc(
                                    module.id,
                                    id.name.as_str(),
                                    &func.params,
                                    func.return_type.as_deref().map(|r| &r.type_annotation),
                                    func.span,
                                    diagnostics,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn register_rpc(
        &mut self,
        module_id: ModuleId,
        name: &str,
        params_ast: &'a FormalParameters<'a>,
        ret_ts: Option<&'a TSType<'a>>,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let src = &self.graph.modules[module_id.0];
        let mut params = Vec::with_capacity(params_ast.items.len());
        let mut ok = true;
        if let Some(rest) = &params_ast.rest {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                rest.span,
                "E0303",
                format!("RPC `{name}` does not support rest parameters"),
            ));
            ok = false;
        }
        for p in &params_ast.items {
            let p_name = match &p.pattern {
                BindingPattern::BindingIdentifier(id) => id.name.as_str().to_owned(),
                _ => "arg".to_owned(),
            };
            let Some(ann) = &p.type_annotation else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    p.span,
                    "E0304",
                    format!(
                        "RPC `{name}` parameter `{p_name}` must have an explicit type annotation"
                    ),
                ));
                ok = false;
                continue;
            };
            if let Some(ty) = self.schemas.resolve_ts_type(
                module_id,
                &ann.type_annotation,
                Some(&p_name),
                diagnostics,
            ) {
                params.push((p_name, ty));
            } else {
                ok = false;
            }
        }

        let Some(ret_ts) = ret_ts else {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                span,
                "E0304",
                format!("RPC `{name}` must have an explicit return type annotation"),
            ));
            return;
        };

        let Some(ret_ty) = self
            .schemas
            .resolve_rpc_return_type(module_id, ret_ts, diagnostics)
        else {
            return;
        };

        if ok {
            self.rpcs.push(IrRpcEndpoint {
                rpc_id: compute_rpc_id(&src.display_path, name),
                name: name.to_owned(),
                source_file: src.display_path.clone(),
                source_symbol: None,
                params,
                ret_ty,
            });
        }
    }

    pub(super) fn collect_module_consts(
        &mut self,
        module: &'a ParsedModule<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        for stmt in &module.program.body {
            let Some(Declaration::VariableDeclaration(var_decl)) = unwrap_export_decl(stmt) else {
                continue;
            };
            if var_decl.kind != VariableDeclarationKind::Const {
                continue;
            }
            for d in &var_decl.declarations {
                let BindingPattern::BindingIdentifier(id) = &d.id else {
                    continue;
                };
                let Some(init) = &d.init else {
                    continue;
                };
                if matches!(
                    unwrap_parens(init),
                    Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
                ) {
                    continue;
                }
                let name = id.name.as_str();
                if matches!(
                    name,
                    "head" | "flushPolicy" | "dynamicHead" | "meta" | "cache" | "staleTime"
                ) {
                    continue;
                }
                let explicit_ty = d.type_annotation.as_deref().and_then(|ann| {
                    let mut tmp_diags = Vec::new();
                    let ty = self.schemas.resolve_ts_type(
                        module.id,
                        &ann.type_annotation,
                        Some(name),
                        &mut tmp_diags,
                    );
                    if ty.is_some() {
                        diagnostics.extend(tmp_diags);
                    }
                    ty
                });
                self.module_consts.insert(
                    (module.id, name.to_owned()),
                    ModuleConstEntry { init, explicit_ty },
                );
            }
        }
    }

    pub(super) fn collect_pure_functions(
        &mut self,
        module: &'a ParsedModule<'a>,
        src: &ModuleSource<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        for stmt in &module.program.body {
            let stmt_span = stmt.span();
            if !has_pure_annotation(module.program, src.source, stmt_span) {
                continue;
            }
            let Some(decl) = unwrap_export_decl(stmt) else {
                continue;
            };
            match decl {
                Declaration::FunctionDeclaration(func) => {
                    if let Some(id) = &func.id {
                        self.register_pure_fn(
                            module.id,
                            id.name.as_str(),
                            id.symbol_id.get(),
                            CompFnAst::Function(func),
                            func.r#async,
                            func.return_type.as_deref().map(|r| &r.type_annotation),
                            diagnostics,
                        );
                    }
                }
                Declaration::VariableDeclaration(var_decl) => {
                    for d in &var_decl.declarations {
                        self.try_register_pure_declarator(module.id, d, diagnostics);
                    }
                }
                _ => {}
            }
        }
    }

    fn try_register_pure_declarator(
        &mut self,
        module_id: ModuleId,
        d: &'a VariableDeclarator<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let BindingPattern::BindingIdentifier(id) = &d.id else {
            return;
        };
        let Some(init) = &d.init else {
            return;
        };
        match unwrap_parens(init) {
            Expression::ArrowFunctionExpression(arrow) => {
                self.register_pure_fn(
                    module_id,
                    id.name.as_str(),
                    id.symbol_id.get(),
                    CompFnAst::Arrow(arrow),
                    arrow.r#async,
                    arrow.return_type.as_deref().map(|r| &r.type_annotation),
                    diagnostics,
                );
            }
            Expression::FunctionExpression(func) => {
                self.register_pure_fn(
                    module_id,
                    id.name.as_str(),
                    id.symbol_id.get(),
                    CompFnAst::Function(func),
                    func.r#async,
                    func.return_type.as_deref().map(|r| &r.type_annotation),
                    diagnostics,
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn register_pure_fn(
        &mut self,
        module_id: ModuleId,
        name: &str,
        symbol_id: Option<SymbolId>,
        fn_ast: CompFnAst<'a>,
        is_async: bool,
        ret_ts: Option<&'a TSType<'a>>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let src = &self.graph.modules[module_id.0];
        if is_async {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                fn_ast.span(),
                "E0303",
                format!("`@pure` function `{name}` cannot be `async`"),
            ));
            return;
        }

        let mut params = Vec::new();
        let mut param_symbols = Vec::new();
        let mut param_patterns = Vec::new();
        let mut ok = true;

        if let Some(rest) = &fn_ast.params().rest {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                rest.span,
                "E0303",
                format!("`@pure` function `{name}` does not support rest parameters"),
            ));
            ok = false;
        }

        for (idx, p) in fn_ast.params().items.iter().enumerate() {
            let p_name = match &p.pattern {
                BindingPattern::BindingIdentifier(id) => id.name.as_str().to_owned(),
                _ => format!("p{idx}"),
            };
            let Some(ann) = &p.type_annotation else {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    p.span,
                    "E0304",
                    format!(
                        "`@pure` function `{name}` parameter `{p_name}` must have a type annotation"
                    ),
                ));
                ok = false;
                continue;
            };
            if let Some(ty) = self.schemas.resolve_ts_type(
                module_id,
                &ann.type_annotation,
                Some(&p_name),
                diagnostics,
            ) {
                let local_id = LocalId(idx as u32);
                params.push(IrParam {
                    local: local_id,
                    name: p_name,
                    ty,
                });
                if let BindingPattern::BindingIdentifier(id) = &p.pattern {
                    if let Some(sym) = id.symbol_id.get() {
                        param_symbols.push((sym, local_id, ty));
                    }
                } else {
                    param_patterns.push((&p.pattern, local_id, ty));
                }
            } else {
                ok = false;
            }
        }

        let (ret_ty, ret_ty_inferred) = if let Some(ts) = ret_ts {
            let Some(ty) = self
                .schemas
                .resolve_ts_type(module_id, ts, Some(name), diagnostics)
            else {
                return;
            };
            (ty, false)
        } else {
            (IrType::Utf8Str, true)
        };

        if ok {
            let fn_id = PureFnId(self.pure_entries.len() as u32);
            self.pure_index.insert((module_id, name.to_owned()), fn_id);
            self.pure_entries.push(PureFnEntry {
                id: fn_id,
                module_id,
                name: name.to_owned(),
                symbol_id,
                params,
                param_symbols,
                param_patterns,
                ret_ty,
                ret_ty_inferred,
                fn_ast,
            });
        }
    }

    pub(super) fn collect_components(
        &mut self,
        module: &'a ParsedModule<'a>,
        src: &ModuleSource<'_>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let mut default_ident_name: Option<String> = None;

        for stmt in &module.program.body {
            if let Statement::ExportDefaultDeclaration(export) = stmt
                && let ExportDefaultDeclarationKind::Identifier(id) = &export.declaration
            {
                default_ident_name = Some(id.name.as_str().to_owned());
            }
        }

        for stmt in &module.program.body {
            let stmt_span = stmt.span();
            if has_pure_annotation(module.program, src.source, stmt_span) {
                continue;
            }
            if let Some(decl) = unwrap_export_decl(stmt) {
                match decl {
                    Declaration::VariableDeclaration(var_decl) => {
                        for d in &var_decl.declarations {
                            self.try_register_component_declarator(
                                module,
                                d,
                                default_ident_name.as_deref(),
                                diagnostics,
                            );
                        }
                    }
                    Declaration::FunctionDeclaration(func) => {
                        if let Some(id) = &func.id
                            && is_component_function(CompFnAst::Function(func))
                        {
                            let name = id.name.as_str();
                            let is_def = default_ident_name.as_deref() == Some(name);
                            let props_ts = first_param_ts_type(&func.params);
                            self.register_component(
                                module.id,
                                name,
                                is_def,
                                props_ts,
                                CompFnAst::Function(func),
                                diagnostics,
                            );
                        }
                    }
                    _ => {}
                }
            } else if let Statement::ExportDefaultDeclaration(export) = stmt {
                match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
                        let name = func.id.as_ref().map_or_else(
                            || default_comp_name(&src.display_path),
                            |id| id.name.as_str().to_owned(),
                        );
                        self.register_component(
                            module.id,
                            &name,
                            true,
                            first_param_ts_type(&func.params),
                            CompFnAst::Function(func),
                            diagnostics,
                        );
                    }
                    ExportDefaultDeclarationKind::ArrowFunctionExpression(arrow) => {
                        let name = default_comp_name(&src.display_path);
                        self.register_component(
                            module.id,
                            &name,
                            true,
                            first_param_ts_type(&arrow.params),
                            CompFnAst::Arrow(arrow),
                            diagnostics,
                        );
                    }
                    ExportDefaultDeclarationKind::FunctionExpression(func) => {
                        let name = func.id.as_ref().map_or_else(
                            || default_comp_name(&src.display_path),
                            |id| id.name.as_str().to_owned(),
                        );
                        self.register_component(
                            module.id,
                            &name,
                            true,
                            first_param_ts_type(&func.params),
                            CompFnAst::Function(func),
                            diagnostics,
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    fn try_register_component_declarator(
        &mut self,
        module: &'a ParsedModule<'a>,
        d: &'a VariableDeclarator<'a>,
        default_ident_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let BindingPattern::BindingIdentifier(id) = &d.id else {
            return;
        };
        let Some(init) = &d.init else {
            return;
        };
        let fn_ast = match unwrap_parens(init) {
            Expression::ArrowFunctionExpression(a) => CompFnAst::Arrow(a),
            Expression::FunctionExpression(f) => CompFnAst::Function(f),
            _ => return,
        };

        let annotation = d
            .type_annotation
            .as_deref()
            .and_then(|ann| extract_component_annotation(module, &ann.type_annotation));

        let name = id.name.as_str();
        let is_def = default_ident_name == Some(name);

        match annotation {
            Some(ComponentTypeAnn::Async { loaded, input }) => {
                self.register_async_component(
                    module.id,
                    name,
                    is_def,
                    loaded,
                    input,
                    fn_ast,
                    diagnostics,
                );
            }
            Some(ComponentTypeAnn::Sync(ann_props)) => {
                let props_ts = ann_props.or_else(|| first_param_ts_type(fn_ast.params()));
                self.register_component(module.id, name, is_def, props_ts, fn_ast, diagnostics);
            }
            None => {
                if !is_component_function(fn_ast) {
                    return;
                }
                let props_ts = first_param_ts_type(fn_ast.params());
                self.register_component(module.id, name, is_def, props_ts, fn_ast, diagnostics);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn register_async_component(
        &mut self,
        module_id: ModuleId,
        name: &str,
        is_default_export: bool,
        loaded_ts: Option<&'a TSType<'a>>,
        input_ts: Option<&'a TSType<'a>>,
        fn_ast: CompFnAst<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let (schema_id, props_type, input_names) = self.schemas.merge_async_component_props(
            module_id,
            name,
            loaded_ts,
            input_ts,
            diagnostics,
        );
        let idx = self.components.len() as u32;
        self.comp_index.insert((module_id, name.to_owned()), idx);
        if is_default_export {
            self.default_comp_index.insert(module_id, idx);
        }
        self.components.push(DiscoveredComponent {
            module_id,
            name: name.to_owned(),
            fn_ast,
            component_idx: idx,
            schema_id,
            props_type,
            async_input_fields: Some(input_names),
        });
    }

    fn register_component(
        &mut self,
        module_id: ModuleId,
        name: &str,
        is_default_export: bool,
        props_ts_type: Option<&'a TSType<'a>>,
        fn_ast: CompFnAst<'a>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) {
        let hint = format!("{name}Props");
        let (schema_id, props_type) = if let Some(ts) = props_ts_type {
            match self
                .schemas
                .resolve_ts_type(module_id, ts, Some(&hint), diagnostics)
            {
                Some(IrType::Struct(sid)) => (sid, IrType::Struct(sid)),
                Some(other) => {
                    let src = &self.graph.modules[module_id.0];
                    diagnostics.push(FrontendDiagnostic::from_span(
                        src,
                        ts.span(),
                        "E0304",
                        format!(
                            "component `{name}` props must be an object/interface type, found `{}`",
                            self.schemas.display_type(other),
                        ),
                    ));
                    let empty = self.schemas.empty_props_schema();
                    (empty, IrType::Struct(empty))
                }
                None => {
                    let empty = self.schemas.empty_props_schema();
                    (empty, IrType::Struct(empty))
                }
            }
        } else {
            let empty = self.schemas.empty_props_schema();
            (empty, IrType::Struct(empty))
        };

        let idx = self.components.len() as u32;
        self.comp_index.insert((module_id, name.to_owned()), idx);
        if is_default_export {
            self.default_comp_index.insert(module_id, idx);
        }
        self.components.push(DiscoveredComponent {
            module_id,
            name: name.to_owned(),
            fn_ast,
            component_idx: idx,
            schema_id,
            props_type,
            async_input_fields: None,
        });
    }
}

fn first_param_ts_type<'a>(params: &'a FormalParameters<'a>) -> Option<&'a TSType<'a>> {
    params
        .items
        .first()
        .and_then(|p| p.type_annotation.as_deref())
        .map(|a| &a.type_annotation)
}

enum ComponentTypeAnn<'a> {
    Sync(Option<&'a TSType<'a>>),
    Async {
        loaded: Option<&'a TSType<'a>>,
        input: Option<&'a TSType<'a>>,
    },
}

fn extract_component_annotation<'a>(
    module: &ParsedModule<'a>,
    ts_ty: &'a TSType<'a>,
) -> Option<ComponentTypeAnn<'a>> {
    match ts_ty {
        TSType::TSTypeReference(tr) => {
            let name = type_name_ident(&tr.type_name)?;
            match module.kelva_symbol(name) {
                Some("Component") => Some(ComponentTypeAnn::Sync(
                    tr.type_arguments
                        .as_ref()
                        .and_then(|args| args.params.first()),
                )),
                Some("AsyncComponent") => {
                    let args = tr.type_arguments.as_ref();
                    Some(ComponentTypeAnn::Async {
                        loaded: args.and_then(|a| a.params.first()),
                        input: args.and_then(|a| a.params.get(1)),
                    })
                }
                _ => None,
            }
        }
        TSType::TSParenthesizedType(p) => extract_component_annotation(module, &p.type_annotation),
        _ => None,
    }
}

fn is_component_function(fn_ast: CompFnAst<'_>) -> bool {
    if let Some(expr) = fn_ast.arrow_expr_body() {
        return expr_contains_jsx(expr);
    }
    let Some(stmts) = fn_ast.body_stmts() else {
        return false;
    };
    stmts.iter().any(stmt_returns_jsx)
}

fn stmt_returns_jsx(stmt: &Statement<'_>) -> bool {
    match stmt {
        Statement::ReturnStatement(ret) => ret.argument.as_ref().is_some_and(expr_contains_jsx),
        Statement::IfStatement(if_s) => {
            stmt_returns_jsx(&if_s.consequent)
                || if_s.alternate.as_ref().is_some_and(stmt_returns_jsx)
        }
        Statement::SwitchStatement(sw) => sw
            .cases
            .iter()
            .any(|c| c.consequent.iter().any(stmt_returns_jsx)),
        Statement::BlockStatement(b) => b.body.iter().any(stmt_returns_jsx),
        _ => false,
    }
}

fn expr_contains_jsx(expr: &Expression<'_>) -> bool {
    match unwrap_parens(expr) {
        Expression::JSXElement(_) | Expression::JSXFragment(_) => true,
        Expression::ConditionalExpression(c) => {
            expr_contains_jsx(&c.consequent) || expr_contains_jsx(&c.alternate)
        }
        Expression::LogicalExpression(l) => {
            expr_contains_jsx(&l.left) || expr_contains_jsx(&l.right)
        }
        _ => false,
    }
}

fn default_comp_name(display_path: &str) -> String {
    let stem = display_path
        .rsplit('/')
        .next()
        .unwrap_or("Page")
        .split('.')
        .next()
        .unwrap_or("Page");
    let out = pascal_case(stem, "");
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("Route{out}")
    } else {
        out
    }
}
