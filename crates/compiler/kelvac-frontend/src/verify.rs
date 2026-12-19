use oxc_ast::ast::{
    Argument, ArrayAssignmentTargetElement, ArrayExpressionElement, ArrowFunctionBody,
    AssignmentTarget, ChainElement, Expression, ObjectPropertyKind, Program,
    SimpleAssignmentTarget, Statement,
};
use oxc_span::{GetSpan, Span};

use crate::diag::FrontendDiagnostic;
use crate::graph::ModuleSource;

const FORBIDDEN_PURE_GLOBALS: &[&str] = &[
    "window",
    "document",
    "globalThis",
    "navigator",
    "localStorage",
    "fetch",
];

pub(crate) fn has_pure_annotation(program: &Program<'_>, source: &str, decl_span: Span) -> bool {
    let mut cursor = decl_span.start as usize;
    for comment in program.comments.iter().rev() {
        let end = comment.span.end as usize;
        if end > cursor {
            continue;
        }
        let between = &source[end..cursor];
        if !between.trim().is_empty() {
            break;
        }
        let text = &source[comment.span.start as usize..end];
        if text.contains("@pure") {
            return true;
        }
        cursor = comment.span.start as usize;
    }
    false
}

pub(crate) fn reject_signal_in_async_boundary(
    src: &ModuleSource<'_>,
    prop_name: &str,
    span: Span,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) {
    diagnostics.push(
        FrontendDiagnostic::from_span(
            src,
            span,
            "E0202",
            format!(
                "cannot pass live `Signal` or `store` prop `{prop_name}` into `<AsyncBoundary>`"
            ),
        )
        .with_help(
            "pass a resolved plain schema value or `ServerHandle` instead of a reactive signal or store",
        ),
    );
}

pub(crate) fn verify_pure_body_statements(
    src: &ModuleSource<'_>,
    stmts: &[Statement<'_>],
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    let mut ok = true;
    for stmt in stmts {
        match stmt {
            Statement::VariableDeclaration(decl) => {
                for d in &decl.declarations {
                    if let Some(init) = &d.init
                        && !verify_pure_expr_constraints(src, init, diagnostics)
                    {
                        ok = false;
                    }
                }
            }
            Statement::IfStatement(if_stmt) => {
                if !verify_pure_expr_constraints(src, &if_stmt.test, diagnostics) {
                    ok = false;
                }
                if !verify_pure_stmt_node(src, &if_stmt.consequent, diagnostics) {
                    ok = false;
                }
                if let Some(alt) = &if_stmt.alternate
                    && !verify_pure_stmt_node(src, alt, diagnostics)
                {
                    ok = false;
                }
            }
            Statement::ReturnStatement(ret) => {
                if let Some(arg) = &ret.argument
                    && !verify_pure_expr_constraints(src, arg, diagnostics)
                {
                    ok = false;
                }
            }
            Statement::BlockStatement(block) => {
                if !verify_pure_body_statements(src, &block.body, diagnostics) {
                    ok = false;
                }
            }
            Statement::WhileStatement(w) => {
                if !verify_pure_expr_constraints(src, &w.test, diagnostics) {
                    ok = false;
                }
                if !verify_pure_stmt_node(src, &w.body, diagnostics) {
                    ok = false;
                }
            }
            Statement::ForOfStatement(for_of) => {
                if !verify_pure_expr_constraints(src, &for_of.right, diagnostics) {
                    ok = false;
                }
                if !verify_pure_stmt_node(src, &for_of.body, diagnostics) {
                    ok = false;
                }
            }
            Statement::SwitchStatement(sw) => {
                if !verify_pure_expr_constraints(src, &sw.discriminant, diagnostics) {
                    ok = false;
                }
                for case in &sw.cases {
                    if let Some(test) = &case.test
                        && !verify_pure_expr_constraints(src, test, diagnostics)
                    {
                        ok = false;
                    }
                    if !verify_pure_body_statements(src, &case.consequent, diagnostics) {
                        ok = false;
                    }
                }
            }
            Statement::ExpressionStatement(es) => {
                if !verify_pure_expr_constraints(src, &es.expression, diagnostics) {
                    ok = false;
                }
            }
            Statement::BreakStatement(_)
            | Statement::ContinueStatement(_)
            | Statement::EmptyStatement(_) => {}
            other => {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    other.span(),
                    "E0303",
                    "statement is not allowed in `@pure` function",
                ));
                ok = false;
            }
        }
    }
    ok
}

fn verify_pure_stmt_node(
    src: &ModuleSource<'_>,
    stmt: &Statement<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    match stmt {
        Statement::BlockStatement(block) => {
            verify_pure_body_statements(src, &block.body, diagnostics)
        }
        other => verify_pure_body_statements(src, std::slice::from_ref(other), diagnostics),
    }
}

pub(crate) fn verify_pure_expr_constraints(
    src: &ModuleSource<'_>,
    expr: &Expression<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    match expr {
        Expression::AwaitExpression(e) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                e.span,
                "E0303",
                "`await` is not allowed inside `@pure` functions",
            ));
            false
        }
        Expression::AssignmentExpression(e) => {
            verify_pure_assignment_target(src, &e.left, diagnostics)
                & verify_pure_expr_constraints(src, &e.right, diagnostics)
        }
        Expression::NewExpression(e) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                e.span,
                "E0303",
                "`new` is not allowed inside `@pure` functions",
            ));
            false
        }
        Expression::YieldExpression(e) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                e.span,
                "E0303",
                "`yield` is not allowed inside `@pure` functions",
            ));
            false
        }
        Expression::ImportExpression(e) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                e.span,
                "E0303",
                "dynamic `import()` is not allowed inside `@pure` functions",
            ));
            false
        }
        Expression::Identifier(id) if FORBIDDEN_PURE_GLOBALS.contains(&id.name.as_str()) => {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                id.span,
                "E0303",
                format!(
                    "browser global `{}` is not allowed inside `@pure` functions",
                    id.name
                ),
            ));
            false
        }
        Expression::ParenthesizedExpression(p) => {
            verify_pure_expr_constraints(src, &p.expression, diagnostics)
        }
        Expression::BinaryExpression(b) => {
            verify_pure_expr_constraints(src, &b.left, diagnostics)
                & verify_pure_expr_constraints(src, &b.right, diagnostics)
        }
        Expression::LogicalExpression(l) => {
            verify_pure_expr_constraints(src, &l.left, diagnostics)
                & verify_pure_expr_constraints(src, &l.right, diagnostics)
        }
        Expression::UnaryExpression(u) => {
            verify_pure_expr_constraints(src, &u.argument, diagnostics)
        }
        Expression::UpdateExpression(u) => {
            verify_pure_simple_assignment_target(src, &u.argument, diagnostics)
        }
        Expression::ConditionalExpression(c) => {
            verify_pure_expr_constraints(src, &c.test, diagnostics)
                & verify_pure_expr_constraints(src, &c.consequent, diagnostics)
                & verify_pure_expr_constraints(src, &c.alternate, diagnostics)
        }
        Expression::StaticMemberExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
        }
        Expression::ComputedMemberExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
                & verify_pure_expr_constraints(src, &m.expression, diagnostics)
        }
        Expression::PrivateFieldExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
        }
        Expression::ChainExpression(c) => match &c.expression {
            ChainElement::CallExpression(call) => {
                verify_pure_call_constraints(src, call, diagnostics)
            }
            ChainElement::ComputedMemberExpression(m) => {
                verify_pure_expr_constraints(src, &m.object, diagnostics)
                    & verify_pure_expr_constraints(src, &m.expression, diagnostics)
            }
            ChainElement::StaticMemberExpression(m) => {
                verify_pure_expr_constraints(src, &m.object, diagnostics)
            }
            ChainElement::PrivateFieldExpression(m) => {
                verify_pure_expr_constraints(src, &m.object, diagnostics)
            }
            ChainElement::TSNonNullExpression(nn) => {
                verify_pure_expr_constraints(src, &nn.expression, diagnostics)
            }
        },
        Expression::CallExpression(call) => verify_pure_call_constraints(src, call, diagnostics),
        Expression::ArrayExpression(arr) => {
            let mut ok = true;
            for elem in &arr.elements {
                match elem {
                    ArrayExpressionElement::SpreadElement(spread) => {
                        if !verify_pure_expr_constraints(src, &spread.argument, diagnostics) {
                            ok = false;
                        }
                    }
                    ArrayExpressionElement::Elision(_) => {}
                    other => {
                        if let Some(expr) = other.as_expression()
                            && !verify_pure_expr_constraints(src, expr, diagnostics)
                        {
                            ok = false;
                        }
                    }
                }
            }
            ok
        }
        Expression::ObjectExpression(obj) => {
            let mut ok = true;
            for prop in &obj.properties {
                match prop {
                    ObjectPropertyKind::ObjectProperty(p) => {
                        if let Some(key_expr) = p.key.as_expression()
                            && !verify_pure_expr_constraints(src, key_expr, diagnostics)
                        {
                            ok = false;
                        }
                        if !verify_pure_expr_constraints(src, &p.value, diagnostics) {
                            ok = false;
                        }
                    }
                    ObjectPropertyKind::SpreadProperty(spread) => {
                        if !verify_pure_expr_constraints(src, &spread.argument, diagnostics) {
                            ok = false;
                        }
                    }
                    ObjectPropertyKind::MethodProperty(_) => {
                        diagnostics.push(FrontendDiagnostic::from_span(
                            src,
                            prop.span(),
                            "E0303",
                            "object methods are not allowed inside `@pure` functions",
                        ));
                        ok = false;
                    }
                }
            }
            ok
        }
        Expression::SequenceExpression(seq) => {
            let mut ok = true;
            for e in &seq.expressions {
                if !verify_pure_expr_constraints(src, e, diagnostics) {
                    ok = false;
                }
            }
            ok
        }
        Expression::TemplateLiteral(tpl) => {
            let mut ok = true;
            for e in &tpl.expressions {
                if !verify_pure_expr_constraints(src, e, diagnostics) {
                    ok = false;
                }
            }
            ok
        }
        Expression::TaggedTemplateExpression(tpl) => {
            let mut ok = verify_pure_expr_constraints(src, &tpl.tag, diagnostics);
            for e in &tpl.quasi.expressions {
                if !verify_pure_expr_constraints(src, e, diagnostics) {
                    ok = false;
                }
            }
            ok
        }
        Expression::ArrowFunctionExpression(f) => {
            let mut ok = true;
            if f.r#async {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    f.span,
                    "E0303",
                    "`async` functions are not allowed inside `@pure` functions",
                ));
                ok = false;
            }
            match &f.body {
                ArrowFunctionBody::FunctionBody(body) => {
                    ok &= verify_pure_body_statements(src, &body.statements, diagnostics);
                }
                other => {
                    if let Some(expr) = other.as_expression() {
                        ok &= verify_pure_expr_constraints(src, expr, diagnostics);
                    }
                }
            }
            ok
        }
        Expression::FunctionExpression(f) => {
            let mut ok = true;
            if f.r#async {
                diagnostics.push(FrontendDiagnostic::from_span(
                    src,
                    f.span,
                    "E0303",
                    "`async` functions are not allowed inside `@pure` functions",
                ));
                ok = false;
            }
            if let Some(body) = &f.body {
                ok &= verify_pure_body_statements(src, &body.statements, diagnostics);
            }
            ok
        }
        Expression::TSAsExpression(ts_as) => {
            verify_pure_expr_constraints(src, &ts_as.expression, diagnostics)
        }
        Expression::TSSatisfiesExpression(sat) => {
            verify_pure_expr_constraints(src, &sat.expression, diagnostics)
        }
        Expression::TSNonNullExpression(nn) => {
            verify_pure_expr_constraints(src, &nn.expression, diagnostics)
        }
        Expression::TSTypeAssertion(ta) => {
            verify_pure_expr_constraints(src, &ta.expression, diagnostics)
        }
        Expression::TSInstantiationExpression(inst) => {
            verify_pure_expr_constraints(src, &inst.expression, diagnostics)
        }
        _ => true,
    }
}

fn verify_pure_call_constraints(
    src: &ModuleSource<'_>,
    call: &oxc_ast::ast::CallExpression<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    let mut ok = verify_pure_expr_constraints(src, &call.callee, diagnostics);
    for arg in &call.arguments {
        match arg {
            Argument::SpreadElement(spread) => {
                if !verify_pure_expr_constraints(src, &spread.argument, diagnostics) {
                    ok = false;
                }
            }
            other => {
                if let Some(expr) = other.as_expression()
                    && !verify_pure_expr_constraints(src, expr, diagnostics)
                {
                    ok = false;
                }
            }
        }
    }
    ok
}

fn verify_pure_simple_assignment_target(
    src: &ModuleSource<'_>,
    target: &SimpleAssignmentTarget<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    match target {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(id)
            if FORBIDDEN_PURE_GLOBALS.contains(&id.name.as_str()) =>
        {
            diagnostics.push(FrontendDiagnostic::from_span(
                src,
                id.span,
                "E0303",
                format!(
                    "browser global `{}` is not allowed inside `@pure` functions",
                    id.name
                ),
            ));
            false
        }
        SimpleAssignmentTarget::StaticMemberExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
        }
        SimpleAssignmentTarget::ComputedMemberExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
                & verify_pure_expr_constraints(src, &m.expression, diagnostics)
        }
        SimpleAssignmentTarget::PrivateFieldExpression(m) => {
            verify_pure_expr_constraints(src, &m.object, diagnostics)
        }
        SimpleAssignmentTarget::TSAsExpression(e) => {
            verify_pure_expr_constraints(src, &e.expression, diagnostics)
        }
        SimpleAssignmentTarget::TSSatisfiesExpression(e) => {
            verify_pure_expr_constraints(src, &e.expression, diagnostics)
        }
        SimpleAssignmentTarget::TSNonNullExpression(e) => {
            verify_pure_expr_constraints(src, &e.expression, diagnostics)
        }
        SimpleAssignmentTarget::TSTypeAssertion(e) => {
            verify_pure_expr_constraints(src, &e.expression, diagnostics)
        }
        SimpleAssignmentTarget::AssignmentTargetIdentifier(_) => true,
    }
}

fn verify_pure_assignment_target(
    src: &ModuleSource<'_>,
    target: &AssignmentTarget<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    if let Some(simple) = target.as_simple_assignment_target() {
        return verify_pure_simple_assignment_target(src, simple, diagnostics);
    }
    match target {
        AssignmentTarget::ArrayAssignmentTarget(arr) => {
            let mut ok = true;
            for elem in &arr.elements {
                match elem {
                    ArrayAssignmentTargetElement::Elision(_) => {}
                    ArrayAssignmentTargetElement::AssignmentTargetWithDefault(d) => {
                        if !(verify_pure_assignment_target(src, &d.binding, diagnostics)
                            & verify_pure_expr_constraints(src, &d.init, diagnostics))
                        {
                            ok = false;
                        }
                    }
                    other => {
                        if let Some(t) = other.as_assignment_target()
                            && !verify_pure_assignment_target(src, t, diagnostics)
                        {
                            ok = false;
                        }
                    }
                }
            }
            if let Some(rest) = &arr.rest
                && !verify_pure_assignment_target(src, &rest.target, diagnostics)
            {
                ok = false;
            }
            ok
        }
        AssignmentTarget::ObjectAssignmentTarget(obj) => {
            let mut ok = true;
            for prop in &obj.properties {
                match prop {
                    oxc_ast::ast::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                        p,
                    ) => {
                        if FORBIDDEN_PURE_GLOBALS.contains(&p.binding.name.as_str()) {
                            diagnostics.push(FrontendDiagnostic::from_span(
                                src,
                                p.binding.span,
                                "E0303",
                                format!(
                                    "browser global `{}` is not allowed inside `@pure` functions",
                                    p.binding.name
                                ),
                            ));
                            ok = false;
                        }
                        if let Some(init) = &p.init
                            && !verify_pure_expr_constraints(src, init, diagnostics)
                        {
                            ok = false;
                        }
                    }
                    oxc_ast::ast::AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                        if let Some(key_expr) = p.name.as_expression()
                            && !verify_pure_expr_constraints(src, key_expr, diagnostics)
                        {
                            ok = false;
                        }
                        if !verify_pure_assignment_target_maybe_default(
                            src,
                            &p.binding,
                            diagnostics,
                        ) {
                            ok = false;
                        }
                    }
                }
            }
            if let Some(rest) = &obj.rest
                && !verify_pure_assignment_target(src, &rest.target, diagnostics)
            {
                ok = false;
            }
            ok
        }
        _ => true,
    }
}

fn verify_pure_assignment_target_maybe_default(
    src: &ModuleSource<'_>,
    target: &oxc_ast::ast::AssignmentTargetMaybeDefault<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> bool {
    match target {
        oxc_ast::ast::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
            verify_pure_assignment_target(src, &d.binding, diagnostics)
                & verify_pure_expr_constraints(src, &d.init, diagnostics)
        }
        other => other
            .as_assignment_target()
            .is_none_or(|t| verify_pure_assignment_target(src, t, diagnostics)),
    }
}
