use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use kelvac_ir::{
    IrAsyncTask, IrHeadMode, IrRoute, IrRouteParam, IrRpcEndpoint, IrStaticHead, IrType, SsrInstr,
    wire,
};
use kelvac_rs_common::{
    ActionSourceMeta, claim_unique, escape_rust_ident, to_pascal_ident, to_snake_raw,
};

use crate::emit::HyperTransportEmitter;

#[derive(Clone)]
pub(crate) struct RouteParamsPlan {
    pub(crate) struct_name: String,
    pub(crate) fields: Vec<(String, String)>,
}

pub(crate) struct RouteLayoutStep {
    pub(crate) comp_snake: String,
    pub(crate) has_slot: bool,
    pub(crate) props_ir_ty: IrType,
    pub(crate) loader_method: Option<String>,
    pub(crate) loader_slot_idx: Option<usize>,
    pub(crate) layout_params: Option<(String, Vec<(String, String)>)>,
    pub(crate) empty_props_expr: Option<String>,
}

pub(crate) struct LayoutLoaderPlan {
    pub(crate) method_name: String,
    pub(crate) props_ty: String,
    pub(crate) params: Option<RouteParamsPlan>,
}

pub(crate) struct AsyncTaskPlan<'a> {
    pub(crate) task: &'a IrAsyncTask,
    pub(crate) method_name: String,
    pub(crate) comp_snake: String,
    pub(crate) comp_has_slot: bool,
    pub(crate) props_ty: String,
    pub(crate) full_props_sid: Option<u16>,
    pub(crate) input_args_sid: Option<u16>,
    pub(crate) input_args_ty: Option<String>,
    pub(crate) loaded_props_sid: Option<u16>,
    pub(crate) loaded_props_ty: Option<String>,
    pub(crate) events_csv: String,
    pub(crate) child_async_tasks: Vec<usize>,
}

pub(crate) struct RoutePlan<'a> {
    pub(crate) route: &'a IrRoute,
    pub(crate) method_name: String,
    pub(crate) comp_snake: String,
    pub(crate) comp_has_slot: bool,
    pub(crate) props_ty: String,
    pub(crate) empty_props_expr: Option<String>,
    pub(crate) params: Option<RouteParamsPlan>,
    pub(crate) dynamic_head: bool,
    pub(crate) default_title: String,
    pub(crate) default_description: Option<String>,
    pub(crate) static_head: Option<IrStaticHead>,
    pub(crate) layouts: Vec<RouteLayoutStep>,
    pub(crate) loaded_layout_count: usize,
    pub(crate) layout_header_key: Option<String>,
    pub(crate) page_async_tasks: Vec<usize>,
    pub(crate) layout_async_tasks: Vec<usize>,
    pub(crate) layout_async_tasks_by_depth: Vec<Vec<usize>>,
    pub(crate) route_events_csv: String,
    pub(crate) uses_handles: bool,
}

pub(crate) struct RpcPlan<'a> {
    pub(crate) rpc: &'a IrRpcEndpoint,
    pub(crate) method_name: String,
    pub(crate) action_idx: Option<usize>,
    pub(crate) param_names: Vec<String>,
    pub(crate) action_meta: Option<ActionSourceMeta>,
}

pub(crate) struct ModulePlans<'a> {
    pub(crate) regular_routes: Vec<RoutePlan<'a>>,
    pub(crate) not_found_routes: Vec<RoutePlan<'a>>,
    pub(crate) layout_loaders: Vec<LayoutLoaderPlan>,
    pub(crate) async_tasks: Vec<AsyncTaskPlan<'a>>,
    pub(crate) rpc_plans: Vec<RpcPlan<'a>>,
    pub(crate) has_method_actions: bool,
}

impl<'a> HyperTransportEmitter<'a> {
    pub(crate) fn build_plans(&self) -> ModulePlans<'a> {
        let regular: Vec<&'a IrRoute> = self.ir.routes.iter().filter(|r| !r.not_found).collect();
        let not_found: Vec<&'a IrRoute> = self.ir.routes.iter().filter(|r| r.not_found).collect();

        let mut used_methods = HashSet::new();
        let mut used_param_structs = HashSet::new();

        let claim_route_methods =
            |routes: &[&IrRoute], used: &mut HashSet<String>| -> Vec<String> {
                routes
                    .iter()
                    .enumerate()
                    .map(|(idx, route)| {
                        let base_slug = route_method_slug(&route.path, route.not_found);
                        escape_rust_ident(&claim_unique(used, base_slug, idx))
                    })
                    .collect()
            };

        let regular_method_names = claim_route_methods(&regular, &mut used_methods);
        let not_found_method_names = claim_route_methods(&not_found, &mut used_methods);

        let mut referenced_layouts = BTreeSet::new();
        let mut layout_raw_params: HashMap<u32, Vec<IrRouteParam>> = HashMap::new();
        for route in regular.iter().chain(not_found.iter()) {
            for (depth, &layout_idx) in route.layout_indices.iter().enumerate() {
                if (layout_idx as usize) < self.ir.components.len() {
                    referenced_layouts.insert(layout_idx);
                    if !layout_raw_params.contains_key(&layout_idx)
                        && let Some(lparams) = route.layout_params.get(depth)
                        && !lparams.is_empty()
                    {
                        layout_raw_params.insert(layout_idx, lparams.clone());
                    }
                }
            }
        }

        let mut layout_loaders = Vec::new();
        let mut layout_loader_by_comp: HashMap<u32, (String, Option<RouteParamsPlan>)> =
            HashMap::new();
        for layout_idx in referenced_layouts {
            let comp = &self.ir.components[layout_idx as usize];
            if self.empty_props_expr(comp.props_type).is_none() {
                let snake = &self.names.comp_snake[layout_idx as usize];
                let method_name = escape_rust_ident(&claim_unique(
                    &mut used_methods,
                    format!("layout_{snake}"),
                    layout_idx as usize,
                ));
                let params = layout_raw_params.get(&layout_idx).map(|raw_list| {
                    build_params_plan(
                        snake,
                        "Layout",
                        layout_idx as usize,
                        raw_list,
                        &mut used_param_structs,
                    )
                });
                layout_loader_by_comp.insert(layout_idx, (method_name.clone(), params.clone()));
                layout_loaders.push(LayoutLoaderPlan {
                    method_name,
                    props_ty: self.views_type(comp.props_type),
                    params,
                });
            }
        }

        let mut async_tasks = Vec::with_capacity(self.ir.async_tasks.len());
        let mut async_task_idx_by_id: HashMap<u32, usize> = HashMap::new();
        for (idx, task) in self.ir.async_tasks.iter().enumerate() {
            let Some(comp) = self.ir.components.get(task.component_idx as usize) else {
                continue;
            };
            let snake = to_snake_raw(&task.name, "task");
            let method_name = escape_rust_ident(&claim_unique(&mut used_methods, snake, idx));
            let plan_idx = async_tasks.len();
            async_task_idx_by_id.insert(task.task_id, plan_idx);
            let struct_sid = |ty: IrType| match ty {
                IrType::Struct(sid) => Some(sid),
                _ => None,
            };
            let full_props_sid = struct_sid(task.props_type);
            let input_args_sid = task.input_props_type.and_then(struct_sid);
            let input_args_ty = input_args_sid.map(|sid| self.views_type(IrType::Struct(sid)));
            let loaded_props_sid = task.loaded_props_type.and_then(struct_sid);
            let loaded_props_ty = loaded_props_sid.map(|sid| self.views_type(IrType::Struct(sid)));
            async_tasks.push(AsyncTaskPlan {
                task,
                method_name,
                comp_snake: self.names.comp_snake[task.component_idx as usize].clone(),
                comp_has_slot: comp.has_slot,
                props_ty: self.views_type(task.props_type),
                full_props_sid,
                input_args_sid,
                input_args_ty,
                loaded_props_sid,
                loaded_props_ty,
                events_csv: task.events.join(","),
                child_async_tasks: Vec::new(),
            });
        }

        for (plan_idx, task_plan) in async_tasks.iter_mut().enumerate() {
            let root_comp = task_plan.task.component_idx;
            let mut task_ids = Vec::new();
            let mut visited_comps = HashSet::new();
            collect_component_async_task_ids(
                &self.ir.components,
                root_comp,
                &mut visited_comps,
                &mut task_ids,
            );
            task_plan.child_async_tasks = task_ids
                .into_iter()
                .filter_map(|id| async_task_idx_by_id.get(&id).copied())
                .filter(|&child_idx| child_idx != plan_idx)
                .collect();
        }

        let regular_routes = self.plan_routes(
            regular,
            regular_method_names,
            &mut used_param_structs,
            &layout_loader_by_comp,
            &async_task_idx_by_id,
        );
        let not_found_routes = self.plan_routes(
            not_found,
            not_found_method_names,
            &mut used_param_structs,
            &layout_loader_by_comp,
            &async_task_idx_by_id,
        );
        let rpc_plans = self.build_rpc_plans(&mut used_methods);
        let has_method_actions = rpc_plans.iter().any(|p| p.action_idx.is_some());

        ModulePlans {
            regular_routes,
            not_found_routes,
            layout_loaders,
            async_tasks,
            rpc_plans,
            has_method_actions,
        }
    }

    fn plan_routes(
        &self,
        routes: Vec<&'a IrRoute>,
        method_names: Vec<String>,
        used_param_structs: &mut HashSet<String>,
        layout_loader_by_comp: &HashMap<u32, (String, Option<RouteParamsPlan>)>,
        async_task_idx_by_id: &HashMap<u32, usize>,
    ) -> Vec<RoutePlan<'a>> {
        routes
            .into_iter()
            .enumerate()
            .zip(method_names)
            .filter_map(|((idx, route), method_name)| {
                self.make_route_plan(
                    route,
                    idx,
                    method_name,
                    used_param_structs,
                    layout_loader_by_comp,
                    async_task_idx_by_id,
                )
            })
            .collect()
    }

    fn make_route_plan(
        &self,
        route: &'a IrRoute,
        idx: usize,
        method_name: String,
        used_param_structs: &mut HashSet<String>,
        layout_loader_by_comp: &HashMap<u32, (String, Option<RouteParamsPlan>)>,
        async_task_idx_by_id: &HashMap<u32, usize>,
    ) -> Option<RoutePlan<'a>> {
        let comp = self.ir.components.get(route.component_idx as usize)?;
        let comp_snake = self.names.comp_snake[route.component_idx as usize].clone();
        let props_ty = self.views_type(comp.props_type);
        let empty_props_expr = self.empty_props_expr(comp.props_type);

        let base_slug = route_method_slug(&route.path, route.not_found);

        let params = (!route.params.is_empty()).then(|| {
            build_params_plan(&base_slug, "Route", idx, &route.params, used_param_structs)
        });

        let (dynamic_head, static_head) = match &route.head {
            IrHeadMode::None => (false, None),
            IrHeadMode::Static {
                title,
                description,
                canonical,
                meta,
                meta_properties,
            } => {
                let sh = IrStaticHead {
                    title: title.clone(),
                    description: description.clone(),
                    canonical: canonical.clone(),
                    meta: meta.clone(),
                    meta_properties: meta_properties.clone(),
                };
                (false, (!sh.is_empty()).then_some(sh))
            }
            IrHeadMode::Dynamic => (true, route.layout_head.clone().filter(|h| !h.is_empty())),
        };
        let default_title = "Kelva".to_owned();
        let default_description = None;

        let mut layouts = Vec::with_capacity(route.layout_indices.len());
        let mut loaded_layout_count = 0usize;
        for &layout_idx in &route.layout_indices {
            let Some(lcomp) = self.ir.components.get(layout_idx as usize) else {
                continue;
            };
            let empty_expr = self.empty_props_expr(lcomp.props_type);
            let loader_entry = layout_loader_by_comp.get(&layout_idx);
            let loader_method = loader_entry.map(|(m, _)| m.clone());
            let layout_params = loader_entry.and_then(|(_, lp_opt)| {
                let lp = lp_opt.as_ref()?;
                let mapped: Vec<(String, String)> = lp
                    .fields
                    .iter()
                    .map(|(lp_field_ident, raw_name)| {
                        let route_field_ident = params
                            .as_ref()
                            .and_then(|rp| {
                                rp.fields
                                    .iter()
                                    .find(|(_, r_raw)| r_raw == raw_name)
                                    .map(|(r_ident, _)| r_ident.clone())
                            })
                            .unwrap_or_default();
                        (lp_field_ident.clone(), route_field_ident)
                    })
                    .collect();
                Some((lp.struct_name.clone(), mapped))
            });
            let loader_slot_idx = loader_method.as_ref().map(|_| {
                let slot = loaded_layout_count;
                loaded_layout_count += 1;
                slot
            });
            layouts.push(RouteLayoutStep {
                comp_snake: self.names.comp_snake[layout_idx as usize].clone(),
                has_slot: lcomp.has_slot,
                props_ir_ty: lcomp.props_type,
                loader_method,
                loader_slot_idx,
                layout_params,
                empty_props_expr: empty_expr,
            });
        }

        let layout_header_key = if layouts.is_empty() {
            None
        } else {
            Some(
                layouts
                    .iter()
                    .map(|l| l.comp_snake.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };

        let page_async_tasks: Vec<usize> = route
            .page_async_task_ids
            .iter()
            .filter_map(|id| async_task_idx_by_id.get(id).copied())
            .collect();

        let layout_async_tasks: Vec<usize> = route
            .layout_async_task_ids
            .iter()
            .filter_map(|id| async_task_idx_by_id.get(id).copied())
            .collect();

        let layout_async_tasks_by_depth: Vec<Vec<usize>> =
            if !route.layout_async_task_ids_by_depth.is_empty() {
                route
                    .layout_async_task_ids_by_depth
                    .iter()
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|id| async_task_idx_by_id.get(id).copied())
                            .collect()
                    })
                    .collect()
            } else if !layout_async_tasks.is_empty() {
                let allowed: HashSet<usize> = layout_async_tasks.iter().copied().collect();
                route
                    .layout_indices
                    .iter()
                    .map(|&l_idx| {
                        let mut tids = Vec::new();
                        let mut visited = HashSet::new();
                        collect_component_async_task_ids(
                            &self.ir.components,
                            l_idx,
                            &mut visited,
                            &mut tids,
                        );
                        tids.into_iter()
                            .filter_map(|id| async_task_idx_by_id.get(&id).copied())
                            .filter(|idx| allowed.contains(idx))
                            .collect()
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let route_events_csv = route.events.join(",");
        let uses_handles = self.route_uses_server_handles(route);

        Some(RoutePlan {
            route,
            method_name,
            comp_snake,
            comp_has_slot: comp.has_slot,
            props_ty,
            empty_props_expr,
            params,
            dynamic_head,
            default_title,
            default_description,
            static_head,
            layouts,
            loaded_layout_count,
            layout_header_key,
            page_async_tasks,
            layout_async_tasks,
            layout_async_tasks_by_depth,
            route_events_csv,
            uses_handles,
        })
    }

    fn route_uses_server_handles(&self, route: &IrRoute) -> bool {
        let mut visited_comps: HashSet<u32> = HashSet::new();
        let mut comp_queue: VecDeque<u32> = VecDeque::new();
        if visited_comps.insert(route.component_idx) {
            comp_queue.push_back(route.component_idx);
        }
        for &l_idx in &route.layout_indices {
            if visited_comps.insert(l_idx) {
                comp_queue.push_back(l_idx);
            }
        }
        for &tid in route
            .page_async_task_ids
            .iter()
            .chain(route.layout_async_task_ids.iter())
        {
            if let Some(task) = self.ir.async_tasks.iter().find(|t| t.task_id == tid)
                && visited_comps.insert(task.component_idx)
            {
                comp_queue.push_back(task.component_idx);
            }
        }

        let mut type_queue: VecDeque<IrType> = VecDeque::new();
        while let Some(cidx) = comp_queue.pop_front() {
            let Some(comp) = self.ir.components.get(cidx as usize) else {
                continue;
            };
            type_queue.push_back(comp.props_type);
            for &(_, ty) in &comp.locals {
                type_queue.push_back(ty);
            }
            collect_comp_children_and_signal_types(
                &comp.body,
                &self.ir.async_tasks,
                &mut visited_comps,
                &mut comp_queue,
                &mut type_queue,
            );
        }

        self.ir
            .collect_reachable_types(type_queue, std::iter::empty())
            .has_server_handle
    }

    fn empty_props_expr(&self, ty: IrType) -> Option<String> {
        match ty {
            IrType::Struct(sid) => {
                if let Some(schema) = self.structs_by_id.get(&sid) {
                    if schema.fields.is_empty() {
                        let name = &self.names.struct_names[&sid];
                        Some(format!("{}::{name} {{}}", self.props_module))
                    } else {
                        None
                    }
                } else {
                    Some("()".to_owned())
                }
            }
            _ => None,
        }
    }

    fn build_rpc_plans(&self, used_methods: &mut HashSet<String>) -> Vec<RpcPlan<'a>> {
        let mut plans = Vec::with_capacity(self.ir.rpcs.len());
        let mut next_action_idx = 0usize;
        for (idx, rpc) in self.ir.rpcs.iter().enumerate() {
            let action_meta = self.rpc_actions.get(&rpc.rpc_id).cloned();
            let action_idx = if action_meta
                .as_ref()
                .is_some_and(|meta| meta.kind == "method")
            {
                let cur = next_action_idx;
                next_action_idx += 1;
                Some(cur)
            } else {
                None
            };
            let method_name = if action_meta.is_some() {
                String::new()
            } else {
                let base = format!("rpc_{}", to_snake_raw(&rpc.name, "endpoint"));
                escape_rust_ident(&claim_unique(used_methods, base, idx))
            };

            let mut used_params = HashSet::from([
                "rpc".to_owned(),
                "handlers".to_owned(),
                "actor_hash".to_owned(),
            ]);
            let mut param_names = Vec::with_capacity(rpc.params.len());
            for (p_idx, (pname, _)) in rpc.params.iter().enumerate() {
                let raw = to_snake_raw(pname, "arg");
                let unique = claim_unique(&mut used_params, raw, p_idx);
                param_names.push(escape_rust_ident(&unique));
            }

            plans.push(RpcPlan {
                rpc,
                method_name,
                action_idx,
                param_names,
                action_meta,
            });
        }
        plans
    }
}

fn build_params_plan(
    slug: &str,
    fallback: &str,
    id: usize,
    raw_list: &[IrRouteParam],
    used_param_structs: &mut HashSet<String>,
) -> RouteParamsPlan {
    let base_pascal = to_pascal_ident(slug, fallback);
    let struct_name = claim_unique(used_param_structs, format!("{base_pascal}Params"), id);
    let mut used_fields = HashSet::new();
    let fields = raw_list
        .iter()
        .enumerate()
        .map(|(p_idx, p)| {
            let raw = to_snake_raw(&p.name, "param");
            (
                escape_rust_ident(&claim_unique(&mut used_fields, raw, p_idx)),
                p.name.clone(),
            )
        })
        .collect();
    RouteParamsPlan {
        struct_name,
        fields,
    }
}

pub(crate) fn normalize_asset_url(raw: &str, asset_base: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with("//") {
        return raw.to_owned();
    }
    let stripped = if !asset_base.is_empty() && asset_base != "/" {
        raw.strip_prefix(asset_base)
            .or_else(|| raw.strip_prefix(asset_base.trim_end_matches('/')))
            .map(|s| s.trim_start_matches('/'))
    } else {
        None
    };
    let default_no_leading = wire::DEFAULT_CHUNK_BASE.trim_start_matches('/');
    let rel = stripped
        .or_else(|| raw.strip_prefix(wire::DEFAULT_CHUNK_BASE))
        .or_else(|| raw.strip_prefix(default_no_leading))
        .unwrap_or_else(|| raw.trim_start_matches('/'));
    rel.to_owned()
}

fn route_segments(path: &str) -> Vec<&str> {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('/').collect()
    }
}

fn route_method_slug(path: &str, not_found: bool) -> String {
    let segs = route_segments(path);
    if segs.is_empty() {
        return if not_found {
            "not_found".to_owned()
        } else {
            "index".to_owned()
        };
    }
    let cleaned: Vec<String> = segs
        .into_iter()
        .map(|s| to_snake_raw(s.trim_start_matches([':', '*']), "seg"))
        .collect();
    if not_found {
        format!("{}_not_found", cleaned.join("_"))
    } else {
        cleaned.join("_")
    }
}

fn collect_component_async_task_ids(
    components: &[kelvac_ir::IrComponent],
    comp_idx: u32,
    visited_comps: &mut HashSet<u32>,
    out_task_ids: &mut Vec<u32>,
) {
    if !visited_comps.insert(comp_idx) {
        return;
    }
    let Some(comp) = components.get(comp_idx as usize) else {
        return;
    };
    collect_instrs_async_task_ids(&comp.body, components, visited_comps, out_task_ids);
}

fn collect_instrs_async_task_ids(
    instrs: &[SsrInstr],
    components: &[kelvac_ir::IrComponent],
    visited_comps: &mut HashSet<u32>,
    out_task_ids: &mut Vec<u32>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::RenderAsyncBoundary { task_id, .. } => {
                if !out_task_ids.contains(task_id) {
                    out_task_ids.push(*task_id);
                }
            }
            SsrInstr::RenderChild { component_idx, .. } => {
                collect_component_async_task_ids(
                    components,
                    *component_idx,
                    visited_comps,
                    out_task_ids,
                );
            }
            _ => {}
        }
        instr.visit_children(|child| {
            collect_instrs_async_task_ids(child, components, visited_comps, out_task_ids);
        });
    }
}

fn collect_comp_children_and_signal_types(
    instrs: &[SsrInstr],
    async_tasks: &[IrAsyncTask],
    visited: &mut HashSet<u32>,
    comp_queue: &mut VecDeque<u32>,
    type_queue: &mut VecDeque<IrType>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::RenderChild { component_idx, .. } if visited.insert(*component_idx) => {
                comp_queue.push_back(*component_idx);
            }
            SsrInstr::RenderAsyncBoundary { task_id, .. } => {
                if let Some(task) = async_tasks.iter().find(|t| t.task_id == *task_id)
                    && visited.insert(task.component_idx)
                {
                    comp_queue.push_back(task.component_idx);
                }
            }
            SsrInstr::AllocSignal { ty, .. } | SsrInstr::Let { ty, .. } => {
                type_queue.push_back(*ty);
            }
            _ => {}
        }
        instr.visit_children(|child| {
            collect_comp_children_and_signal_types(
                child,
                async_tasks,
                visited,
                comp_queue,
                type_queue,
            );
        });
    }
}
