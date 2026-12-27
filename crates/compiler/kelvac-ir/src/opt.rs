use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{
    IrBindTarget, IrComponent, IrExpr, IrFunction, IrPureStmt, IrStructSchema, IrType, LocalId,
    NodeSlotId, PureFnId, ScopeSlotId, SsrInstr, SsrIrModule, TextSegLen, escape_html_bytes,
    try_utf16_code_units,
};

pub fn optimize_module(module: &mut SsrIrModule) {
    coalesce_static_bytes(module);
    eliminate_dead_scopes_and_nodes(module);
    elide_escapes(module);
    for component in &mut module.components {
        merge_adjacent_static_bytes(&mut component.body);
    }
    prune_dead_structs(module);
}

pub fn prune_dead_components(module: &mut SsrIrModule) {
    if module.routes.is_empty() || module.components.is_empty() {
        return;
    }
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    for route in &module.routes {
        if visited.insert(route.component_idx) {
            queue.push_back(route.component_idx);
        }
        for &layout_idx in &route.layout_indices {
            if visited.insert(layout_idx) {
                queue.push_back(layout_idx);
            }
        }
    }
    let task_by_id: HashMap<u32, u32> = module
        .async_tasks
        .iter()
        .map(|t| (t.task_id, t.component_idx))
        .collect();
    let mut live_tasks = HashSet::new();

    while let Some(idx) = queue.pop_front() {
        if let Some(comp) = module.components.get(idx as usize) {
            collect_child_components(
                &comp.body,
                &task_by_id,
                &mut visited,
                &mut live_tasks,
                &mut queue,
            );
        }
    }

    let prune_tasks = live_tasks.len() < module.async_tasks.len();
    if visited.len() >= module.components.len() && !prune_tasks {
        return;
    }

    if prune_tasks {
        module
            .async_tasks
            .retain(|task| live_tasks.contains(&task.task_id));
    }

    if visited.len() < module.components.len() {
        let mut remap: HashMap<u32, u32> = HashMap::with_capacity(visited.len());
        let mut kept = Vec::with_capacity(visited.len());
        for (old_idx, comp) in std::mem::take(&mut module.components)
            .into_iter()
            .enumerate()
        {
            if visited.contains(&(old_idx as u32)) {
                let new_idx = kept.len() as u32;
                remap.insert(old_idx as u32, new_idx);
                kept.push(comp);
            }
        }
        for comp in &mut kept {
            remap_child_components(&mut comp.body, &remap);
        }
        module.components = kept;
        for route in &mut module.routes {
            if let Some(&new_idx) = remap.get(&route.component_idx) {
                route.component_idx = new_idx;
            }
            for layout_idx in &mut route.layout_indices {
                if let Some(&new_idx) = remap.get(layout_idx) {
                    *layout_idx = new_idx;
                }
            }
        }
        for task in &mut module.async_tasks {
            if let Some(&new_idx) = remap.get(&task.component_idx) {
                task.component_idx = new_idx;
            }
        }
    }
    prune_dead_structs(module);
}

fn collect_child_components(
    instrs: &[SsrInstr],
    task_by_id: &HashMap<u32, u32>,
    visited: &mut HashSet<u32>,
    live_tasks: &mut HashSet<u32>,
    queue: &mut VecDeque<u32>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::RenderChild { component_idx, .. } => {
                if visited.insert(*component_idx) {
                    queue.push_back(*component_idx);
                }
            }
            SsrInstr::RenderAsyncBoundary { task_id, .. } => {
                if live_tasks.insert(*task_id)
                    && let Some(&comp_idx) = task_by_id.get(task_id)
                    && visited.insert(comp_idx)
                {
                    queue.push_back(comp_idx);
                }
            }
            _ => {}
        }
        instr.visit_children(|child| {
            collect_child_components(child, task_by_id, visited, live_tasks, queue);
        });
    }
}

fn remap_child_components(instrs: &mut [SsrInstr], remap: &HashMap<u32, u32>) {
    for instr in instrs {
        if let SsrInstr::RenderChild { component_idx, .. } = instr
            && let Some(&new_idx) = remap.get(component_idx)
        {
            *component_idx = new_idx;
        }
        instr.visit_children_mut(|child| remap_child_components(child, remap));
    }
}

pub fn prune_dead_structs(module: &mut SsrIrModule) {
    if module.structs.is_empty()
        && module.enums.is_empty()
        && module.tuples.is_empty()
        && module.unions.is_empty()
    {
        return;
    }
    let mut seed_structs = HashSet::new();
    let mut queue: VecDeque<IrType> = VecDeque::new();

    for comp in &module.components {
        seed_structs.insert(comp.schema_id);
        queue.push_back(comp.props_type);
        for &(_, ty) in &comp.locals {
            queue.push_back(ty);
        }
        collect_instr_types(&comp.body, &mut seed_structs, &mut queue);
    }
    for func in &module.functions {
        queue.push_back(func.ret_ty);
        for p in &func.params {
            queue.push_back(p.ty);
        }
        for &(_, ty) in &func.locals {
            queue.push_back(ty);
        }
        collect_pure_stmt_types(&func.body, &mut seed_structs, &mut queue);
    }
    for rpc in &module.rpcs {
        for &(_, ty) in &rpc.params {
            queue.push_back(ty);
        }
        queue.push_back(rpc.ret_ty);
    }
    for task in &module.async_tasks {
        queue.push_back(task.props_type);
        if let Some(ty) = task.input_props_type {
            queue.push_back(ty);
        }
        if let Some(ty) = task.loaded_props_type {
            queue.push_back(ty);
        }
    }

    let reachable = module.collect_reachable_types(queue, seed_structs);
    module
        .structs
        .retain(|s| reachable.structs.contains(&s.schema_id));
    module
        .enums
        .retain(|e| reachable.enums.contains(&e.schema_id));
    module
        .tuples
        .retain(|t| reachable.tuples.contains(&t.schema_id));
    module
        .unions
        .retain(|u| reachable.unions.contains(&u.schema_id));
}

fn collect_instr_types(
    instrs: &[SsrInstr],
    live_structs: &mut HashSet<u16>,
    queue: &mut VecDeque<IrType>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::Let { ty, expr, .. }
            | SsrInstr::AllocSignal { ty, init: expr, .. }
            | SsrInstr::WriteNumber { expr, ty }
            | SsrInstr::ForEach {
                item_ty: ty,
                iter: expr,
                ..
            } => {
                queue.push_back(*ty);
                collect_expr_types(expr, live_structs, queue);
            }
            SsrInstr::Assign { expr, .. }
            | SsrInstr::WriteEscapedText { expr, .. }
            | SsrInstr::WriteTrustedHtml(expr)
            | SsrInstr::WriteDynamicAttrs { expr }
            | SsrInstr::OpenDynamicTag { tag_expr: expr }
            | SsrInstr::CloseDynamicTag { tag_expr: expr }
            | SsrInstr::RenderChild {
                props_expr: expr, ..
            }
            | SsrInstr::If { cond: expr, .. } => {
                collect_expr_types(expr, live_structs, queue);
            }
            SsrInstr::EncodeScope {
                schema_id,
                captures,
                ..
            } => {
                if let Some(sid) = schema_id {
                    live_structs.insert(*sid);
                }
                for c in captures {
                    collect_expr_types(c, live_structs, queue);
                }
            }
            SsrInstr::RenderAsyncBoundary { input_args, .. } => {
                for (_, expr) in input_args {
                    collect_expr_types(expr, live_structs, queue);
                }
            }
            _ => {}
        }
        instr.visit_children(|child| collect_instr_types(child, live_structs, queue));
    }
}

fn collect_pure_stmt_types(
    stmts: &[IrPureStmt],
    live_structs: &mut HashSet<u16>,
    queue: &mut VecDeque<IrType>,
) {
    for stmt in stmts {
        match stmt {
            IrPureStmt::Let { ty, expr, .. } => {
                queue.push_back(*ty);
                collect_expr_types(expr, live_structs, queue);
            }
            IrPureStmt::Assign { expr, .. } | IrPureStmt::Return(expr) => {
                collect_expr_types(expr, live_structs, queue);
            }
            IrPureStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_expr_types(cond, live_structs, queue);
                collect_pure_stmt_types(then_body, live_structs, queue);
                collect_pure_stmt_types(else_body, live_structs, queue);
            }
            IrPureStmt::While { cond, body } => {
                collect_expr_types(cond, live_structs, queue);
                collect_pure_stmt_types(body, live_structs, queue);
            }
            IrPureStmt::ForEach {
                item_ty,
                iter,
                body,
                ..
            } => {
                queue.push_back(*item_ty);
                collect_expr_types(iter, live_structs, queue);
                collect_pure_stmt_types(body, live_structs, queue);
            }
            IrPureStmt::Break | IrPureStmt::Continue => {}
        }
    }
}

fn collect_expr_types(
    expr: &IrExpr,
    live_structs: &mut HashSet<u16>,
    queue: &mut VecDeque<IrType>,
) {
    match expr {
        IrExpr::StructLit { schema_id, fields } => {
            live_structs.insert(*schema_id);
            for f in fields {
                collect_expr_types(f, live_structs, queue);
            }
        }
        IrExpr::Field { base, ty, .. } | IrExpr::OptionalField { base, ty, .. } => {
            queue.push_back(*ty);
            collect_expr_types(base, live_structs, queue);
        }
        IrExpr::Cast {
            expr: inner,
            target_ty: ty,
        }
        | IrExpr::UnaryOp {
            expr: inner, ty, ..
        } => {
            queue.push_back(*ty);
            collect_expr_types(inner, live_structs, queue);
        }
        IrExpr::FormatFixed { val: inner, .. }
        | IrExpr::CollectionLen(inner)
        | IrExpr::IsSome(inner)
        | IrExpr::ToBool(inner)
        | IrExpr::TypeOf(inner) => collect_expr_types(inner, live_structs, queue),
        IrExpr::BinOp { lhs, rhs, ty, .. }
        | IrExpr::NullishCoalesce { lhs, rhs, ty }
        | IrExpr::Index {
            base: lhs,
            index: rhs,
            ty,
        }
        | IrExpr::OptionalIndex {
            base: lhs,
            index: rhs,
            ty,
        } => {
            queue.push_back(*ty);
            collect_expr_types(lhs, live_structs, queue);
            collect_expr_types(rhs, live_structs, queue);
        }
        IrExpr::Ternary {
            cond,
            then_expr,
            else_expr,
            ty,
        } => {
            queue.push_back(*ty);
            collect_expr_types(cond, live_structs, queue);
            collect_expr_types(then_expr, live_structs, queue);
            collect_expr_types(else_expr, live_structs, queue);
        }
        IrExpr::PureCall { args, ret_ty, .. } | IrExpr::CallBuiltin { args, ret_ty, .. } => {
            queue.push_back(*ret_ty);
            for a in args {
                collect_expr_types(a, live_structs, queue);
            }
        }
        IrExpr::ListLit { items, ty } => {
            queue.push_back(*ty);
            for i in items {
                collect_expr_types(i, live_structs, queue);
            }
        }
        IrExpr::StrConcat(parts) => {
            for p in parts {
                collect_expr_types(p, live_structs, queue);
            }
        }
        IrExpr::ConstNull
        | IrExpr::ConstBool(_)
        | IrExpr::ConstI32(_)
        | IrExpr::ConstI64(_)
        | IrExpr::ConstF64(_)
        | IrExpr::ConstStr(_)
        | IrExpr::Props
        | IrExpr::Local(_) => {}
    }
}

pub fn coalesce_static_bytes(module: &mut SsrIrModule) {
    for component in &mut module.components {
        coalesce_component_static_bytes(component);
    }
}

fn coalesce_component_static_bytes(component: &mut IrComponent) {
    let mut env = HashMap::new();
    let mut remaining_dynamic_uses = HashSet::new();
    fold_text_runs_flow_sensitive(&mut component.body, &mut env, &mut remaining_dynamic_uses);

    let mut expr_read_locals = HashSet::new();
    collect_all_expr_locals(&component.body, &mut expr_read_locals);

    let live_local_reads: HashSet<LocalId> = expr_read_locals
        .union(&remaining_dynamic_uses)
        .copied()
        .collect();

    fold_const_writes(&mut component.body, &live_local_reads);
    merge_adjacent_static_bytes(&mut component.body);
}

fn fold_text_runs_flow_sensitive(
    instrs: &mut [SsrInstr],
    env: &mut HashMap<LocalId, u16>,
    remaining_dynamic_uses: &mut HashSet<LocalId>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::Let { dst, .. } | SsrInstr::Assign { dst, .. } => {
                env.remove(dst);
            }
            SsrInstr::WriteEscapedText {
                expr,
                utf16_len_dst: Some(dst),
            } => {
                if let IrExpr::ConstStr(s) = expr
                    && let Some(units) = try_utf16_code_units(s)
                {
                    env.insert(*dst, units);
                } else {
                    env.remove(dst);
                }
            }
            SsrInstr::AllocTextRun { seg_lens, .. } => {
                for seg in seg_lens {
                    if let TextSegLen::DynamicUtf16(local) = *seg {
                        if let Some(&static_len) = env.get(&local) {
                            *seg = TextSegLen::StaticUtf16(static_len);
                        } else {
                            remaining_dynamic_uses.insert(local);
                        }
                    }
                }
            }
            SsrInstr::If {
                then_body,
                else_body,
                ..
            } => {
                let mut then_env = env.clone();
                let mut else_env = env.clone();
                fold_text_runs_flow_sensitive(then_body, &mut then_env, remaining_dynamic_uses);
                fold_text_runs_flow_sensitive(else_body, &mut else_env, remaining_dynamic_uses);
                env.clear();
                for (local, then_len) in then_env {
                    if else_env.get(&local) == Some(&then_len) {
                        env.insert(local, then_len);
                    }
                }
            }
            SsrInstr::ForEach { item_var, body, .. } => {
                let mut written = HashSet::new();
                written.insert(*item_var);
                collect_written_locals(body, &mut written);

                let mut body_env = env.clone();
                for local in &written {
                    body_env.remove(local);
                }
                fold_text_runs_flow_sensitive(body, &mut body_env, remaining_dynamic_uses);

                for local in &written {
                    env.remove(local);
                }
            }
            SsrInstr::RenderSlot { fallback, .. } => {
                let mut fb_env = env.clone();
                fold_text_runs_flow_sensitive(fallback, &mut fb_env, remaining_dynamic_uses);
                env.clear();
            }
            other => {
                let mut written = HashSet::new();
                other.visit_children(|child| collect_written_locals(child, &mut written));
                other.visit_children_mut(|child| {
                    let mut child_env = env.clone();
                    for local in &written {
                        child_env.remove(local);
                    }
                    fold_text_runs_flow_sensitive(child, &mut child_env, remaining_dynamic_uses);
                });
                for local in &written {
                    env.remove(local);
                }
            }
        }
    }
}

fn collect_written_locals(instrs: &[SsrInstr], out: &mut HashSet<LocalId>) {
    for instr in instrs {
        match instr {
            SsrInstr::Let { dst, .. }
            | SsrInstr::Assign { dst, .. }
            | SsrInstr::WriteEscapedText {
                utf16_len_dst: Some(dst),
                ..
            } => {
                out.insert(*dst);
            }
            SsrInstr::ForEach { item_var, .. } => {
                out.insert(*item_var);
            }
            _ => {}
        }
        instr.visit_children(|child| collect_written_locals(child, out));
    }
}

fn collect_all_expr_locals(instrs: &[SsrInstr], out: &mut HashSet<LocalId>) {
    for instr in instrs {
        match instr {
            SsrInstr::Let { expr, .. }
            | SsrInstr::Assign { expr, .. }
            | SsrInstr::AllocSignal { init: expr, .. }
            | SsrInstr::WriteNumber { expr, .. }
            | SsrInstr::WriteEscapedText { expr, .. }
            | SsrInstr::WriteTrustedHtml(expr)
            | SsrInstr::WriteDynamicAttrs { expr }
            | SsrInstr::OpenDynamicTag { tag_expr: expr }
            | SsrInstr::CloseDynamicTag { tag_expr: expr }
            | SsrInstr::RenderChild {
                props_expr: expr, ..
            }
            | SsrInstr::If { cond: expr, .. }
            | SsrInstr::ForEach { iter: expr, .. } => collect_expr_locals(expr, out),
            SsrInstr::EncodeScope { captures, .. } => {
                for expr in captures {
                    collect_expr_locals(expr, out);
                }
            }
            SsrInstr::RenderAsyncBoundary { input_args, .. } => {
                for (_, expr) in input_args {
                    collect_expr_locals(expr, out);
                }
            }
            _ => {}
        }
        instr.visit_children(|child| collect_all_expr_locals(child, out));
    }
}

fn collect_expr_locals(expr: &IrExpr, out: &mut HashSet<LocalId>) {
    match expr {
        IrExpr::Local(id) => {
            out.insert(*id);
        }
        IrExpr::Field { base, .. }
        | IrExpr::OptionalField { base, .. }
        | IrExpr::Cast { expr: base, .. }
        | IrExpr::UnaryOp { expr: base, .. }
        | IrExpr::FormatFixed { val: base, .. }
        | IrExpr::CollectionLen(base)
        | IrExpr::IsSome(base)
        | IrExpr::ToBool(base)
        | IrExpr::TypeOf(base) => collect_expr_locals(base, out),
        IrExpr::BinOp { lhs, rhs, .. }
        | IrExpr::NullishCoalesce { lhs, rhs, .. }
        | IrExpr::Index {
            base: lhs,
            index: rhs,
            ..
        }
        | IrExpr::OptionalIndex {
            base: lhs,
            index: rhs,
            ..
        } => {
            collect_expr_locals(lhs, out);
            collect_expr_locals(rhs, out);
        }
        IrExpr::Ternary {
            cond,
            then_expr,
            else_expr,
            ..
        } => {
            collect_expr_locals(cond, out);
            collect_expr_locals(then_expr, out);
            collect_expr_locals(else_expr, out);
        }
        IrExpr::StrConcat(parts)
        | IrExpr::PureCall { args: parts, .. }
        | IrExpr::StructLit { fields: parts, .. }
        | IrExpr::ListLit { items: parts, .. }
        | IrExpr::CallBuiltin { args: parts, .. } => {
            for part in parts {
                collect_expr_locals(part, out);
            }
        }
        IrExpr::ConstNull
        | IrExpr::ConstBool(_)
        | IrExpr::ConstI32(_)
        | IrExpr::ConstI64(_)
        | IrExpr::ConstF64(_)
        | IrExpr::ConstStr(_)
        | IrExpr::Props => {}
    }
}

fn fold_const_writes(instrs: &mut [SsrInstr], live_local_reads: &HashSet<LocalId>) {
    for instr in instrs {
        match instr {
            SsrInstr::WriteEscapedText {
                expr: IrExpr::ConstStr(s),
                utf16_len_dst,
            } => {
                let can_fold = match utf16_len_dst {
                    None => true,
                    Some(dst) => !live_local_reads.contains(dst),
                };
                if can_fold {
                    let bytes = escape_html_bytes(s);
                    *instr = SsrInstr::WriteStaticBytes(bytes);
                }
            }
            SsrInstr::WriteTrustedHtml(IrExpr::ConstStr(s)) => {
                let bytes = std::mem::take(s).into_bytes();
                *instr = SsrInstr::WriteStaticBytes(bytes);
            }
            other => {
                other.visit_children_mut(|child| fold_const_writes(child, live_local_reads));
            }
        }
    }
}

fn merge_adjacent_static_bytes(instrs: &mut Vec<SsrInstr>) {
    let mut out = Vec::with_capacity(instrs.len());
    for mut instr in std::mem::take(instrs) {
        instr.visit_children_mut(merge_adjacent_static_bytes);

        match instr {
            SsrInstr::WriteStaticBytes(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                if let Some(SsrInstr::WriteStaticBytes(prev)) = out.last_mut() {
                    prev.extend_from_slice(&bytes);
                } else {
                    out.push(SsrInstr::WriteStaticBytes(bytes));
                }
            }
            other => out.push(other),
        }
    }
    *instrs = out;
}

pub fn eliminate_dead_scopes_and_nodes(module: &mut SsrIrModule) {
    for component in &mut module.components {
        eliminate_component_dead_scopes_and_nodes(component);
    }
}

fn eliminate_component_dead_scopes_and_nodes(component: &mut IrComponent) {
    let mut live_nodes = HashSet::new();
    let mut live_scopes = HashSet::new();
    let mut scope_parents = HashMap::new();

    collect_live_refs(
        &component.body,
        &mut live_nodes,
        &mut live_scopes,
        &mut scope_parents,
    );

    let mut worklist: Vec<ScopeSlotId> = live_scopes.iter().copied().collect();
    while let Some(scope) = worklist.pop() {
        if let Some(&parent) = scope_parents.get(&scope)
            && live_scopes.insert(parent)
        {
            worklist.push(parent);
        }
    }

    strip_dead_instrs(&mut component.body, &live_nodes, &live_scopes);
}

fn collect_live_refs(
    instrs: &[SsrInstr],
    live_nodes: &mut HashSet<NodeSlotId>,
    live_scopes: &mut HashSet<ScopeSlotId>,
    scope_parents: &mut HashMap<ScopeSlotId, ScopeSlotId>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::EncodeScope {
                dst_scope,
                parent_scope: Some(parent),
                ..
            } => {
                scope_parents.insert(*dst_scope, *parent);
            }
            SsrInstr::AllocTextRun { node, .. } | SsrInstr::KeepNodeRef { node, .. } => {
                live_nodes.insert(*node);
            }
            SsrInstr::BindDom { target, .. } | SsrInstr::BindPropDom { target, .. } => match target
            {
                IrBindTarget::TextFull { node }
                | IrBindTarget::Attr { node, .. }
                | IrBindTarget::StructuralBlock {
                    anchor_node: node, ..
                } => {
                    live_nodes.insert(*node);
                }
                IrBindTarget::TextPart { .. } => {}
            },
            SsrInstr::WriteMountAttr { node, scope, .. } => {
                live_nodes.insert(*node);
                live_scopes.insert(*scope);
            }
            SsrInstr::WriteIslandAttr { scope, .. } => {
                live_scopes.insert(*scope);
            }
            SsrInstr::WriteActionAttr {
                scope, mount_node, ..
            } => {
                live_scopes.insert(*scope);
                if let Some(node) = mount_node {
                    live_nodes.insert(*node);
                }
            }
            SsrInstr::RenderChild { handler_props, .. } => {
                for h in handler_props {
                    live_scopes.insert(h.scope);
                    if let Some(node) = h.mount_node {
                        live_nodes.insert(node);
                    }
                }
            }
            _ => {}
        }
        instr.visit_children(|child| {
            collect_live_refs(child, live_nodes, live_scopes, scope_parents);
        });
    }
}

fn strip_dead_instrs(
    instrs: &mut Vec<SsrInstr>,
    live_nodes: &HashSet<NodeSlotId>,
    live_scopes: &HashSet<ScopeSlotId>,
) {
    instrs.retain_mut(|instr| {
        match instr {
            SsrInstr::AllocNodeId { dst } => return live_nodes.contains(dst),
            SsrInstr::WriteNodeIdAttr { node, .. } => return live_nodes.contains(node),
            SsrInstr::EncodeScope { dst_scope, .. } => return live_scopes.contains(dst_scope),
            other => {
                other.visit_children_mut(|child| strip_dead_instrs(child, live_nodes, live_scopes));
            }
        }
        true
    });
}

pub fn elide_escapes(module: &mut SsrIrModule) {
    let structs: HashMap<u16, &IrStructSchema> =
        module.structs.iter().map(|s| (s.schema_id, s)).collect();
    let functions: HashMap<PureFnId, &IrFunction> =
        module.functions.iter().map(|f| (f.id, f)).collect();

    for component in &mut module.components {
        let mut local_types: HashMap<LocalId, IrType> = component.locals.iter().copied().collect();
        let mut ctx = TypeInferCtx {
            props_type: component.props_type,
            structs: &structs,
            functions: &functions,
            local_types: &mut local_types,
        };
        elide_escapes_in_block(&mut component.body, &mut ctx);
    }
}

struct TypeInferCtx<'a> {
    props_type: IrType,
    structs: &'a HashMap<u16, &'a IrStructSchema>,
    functions: &'a HashMap<PureFnId, &'a IrFunction>,
    local_types: &'a mut HashMap<LocalId, IrType>,
}

impl TypeInferCtx<'_> {
    fn with_child_scope(&self, f: impl FnOnce(&mut TypeInferCtx<'_>)) {
        let mut local_types = self.local_types.clone();
        let mut child = TypeInferCtx {
            props_type: self.props_type,
            structs: self.structs,
            functions: self.functions,
            local_types: &mut local_types,
        };
        f(&mut child);
    }

    fn infer(&self, expr: &IrExpr) -> Option<IrType> {
        expr.infer_type(
            self.props_type,
            self.structs,
            self.functions,
            self.local_types,
        )
    }
}

fn elide_escapes_in_block(instrs: &mut [SsrInstr], ctx: &mut TypeInferCtx<'_>) {
    for instr in instrs {
        match instr {
            SsrInstr::Let { dst, ty, .. } => {
                ctx.local_types.insert(*dst, *ty);
            }
            SsrInstr::WriteEscapedText {
                expr,
                utf16_len_dst: None,
            } => {
                if let Some(ty) = ctx.infer(expr) {
                    match ty {
                        IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 => {
                            let moved_expr = std::mem::replace(expr, IrExpr::ConstNull);
                            *instr = SsrInstr::WriteNumber {
                                expr: moved_expr,
                                ty,
                            };
                        }
                        IrType::TrustedHtml => {
                            let moved_expr = std::mem::replace(expr, IrExpr::ConstNull);
                            *instr = SsrInstr::WriteTrustedHtml(moved_expr);
                        }
                        _ => {}
                    }
                }
            }
            SsrInstr::ForEach {
                item_var,
                item_ty,
                body,
                ..
            } => {
                ctx.with_child_scope(|c| {
                    c.local_types.insert(*item_var, *item_ty);
                    elide_escapes_in_block(body, c);
                });
            }
            other => {
                other.visit_children_mut(|child| {
                    if !child.is_empty() {
                        ctx.with_child_scope(|c| elide_escapes_in_block(child, c));
                    }
                });
            }
        }
    }
}
