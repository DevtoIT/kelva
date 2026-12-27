mod builtins;
mod eval;
mod kbp;
mod route;

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use kelva_kbp::KbpBuilder;
use kelvac_ir::{
    IrType, LocalId, NodeSlotId, PureFnId, ScopeSlotId, SigSlotId, SsrIrModule, TextRunSlotId,
};
use serde::{Deserialize, Serialize};

pub use kelva_kbp::b85::encode as encode_b85;
pub use kelvac_ir::dev_protocol::IrValue;

use self::eval::{RenderState, SlotCallback};
use self::route::{match_sorted_route, sort_route_indices};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterpOutput {
    pub html: String,
    pub b85_kbp: String,
    pub build_hash: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotReloadKind {
    MarkupOnly,
    SchemaChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterpError {
    ComponentNotFound(String),
    ComponentIndexOutOfBounds(u32),
    RouteNotFound(String),
    PureFunctionNotFound(PureFnId),
    MissingLocal(LocalId),
    MissingNodeSlot(NodeSlotId),
    MissingSigSlot(SigSlotId),
    MissingScopeSlot(ScopeSlotId),
    MissingTextRunSlot(TextRunSlotId),
    TypeMismatch {
        expected: &'static str,
        got: &'static str,
    },
    SchemaNotFound(u16),
    FieldOutOfBounds {
        schema_id: u16,
        field_idx: u16,
    },
    MaxRecursionDepthExceeded,
    MaxLoopIterationsExceeded,
}

impl fmt::Display for InterpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ComponentNotFound(name) => write!(f, "component not found: {name}"),
            Self::ComponentIndexOutOfBounds(idx) => {
                write!(f, "component index out of bounds: {idx}")
            }
            Self::RouteNotFound(path) => write!(f, "no route matches path: {path}"),
            Self::PureFunctionNotFound(id) => write!(f, "pure function not found: {}", id.0),
            Self::MissingLocal(id) => write!(f, "uninitialized local slot: {}", id.0),
            Self::MissingNodeSlot(id) => write!(f, "uninitialized node slot: {}", id.0),
            Self::MissingSigSlot(id) => write!(f, "uninitialized signal slot: {}", id.0),
            Self::MissingScopeSlot(id) => write!(f, "uninitialized scope slot: {}", id.0),
            Self::MissingTextRunSlot(id) => write!(f, "uninitialized text run slot: {}", id.0),
            Self::TypeMismatch { expected, got } => {
                write!(f, "type mismatch: expected {expected}, got {got}")
            }
            Self::SchemaNotFound(id) => write!(f, "schema not found: {id}"),
            Self::FieldOutOfBounds {
                schema_id,
                field_idx,
            } => write!(
                f,
                "field index {field_idx} out of bounds for schema {schema_id}"
            ),
            Self::MaxRecursionDepthExceeded => {
                f.write_str("maximum component/function recursion depth exceeded")
            }
            Self::MaxLoopIterationsExceeded => f.write_str("maximum loop iteration limit exceeded"),
        }
    }
}

impl Error for InterpError {}

#[derive(Debug, Clone)]
pub struct IrInterpreter {
    module: SsrIrModule,
    sorted_regular: Vec<usize>,
    sorted_not_found: Vec<usize>,
}

impl IrInterpreter {
    pub fn new(module: SsrIrModule) -> Self {
        let (sorted_regular, sorted_not_found) = sort_route_indices(&module.routes);
        Self {
            module,
            sorted_regular,
            sorted_not_found,
        }
    }

    pub const fn module(&self) -> &SsrIrModule {
        &self.module
    }

    pub fn classify_reload(&self, next: &SsrIrModule) -> HotReloadKind {
        if schema_signature(&self.module) == schema_signature(next) {
            HotReloadKind::MarkupOnly
        } else {
            HotReloadKind::SchemaChanged
        }
    }

    pub(crate) fn matches_route(&self, path: &str) -> bool {
        match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )
        .is_some()
    }

    pub fn hot_reload(&mut self, next: SsrIrModule) -> HotReloadKind {
        let same_schema = schema_signature(&self.module) == schema_signature(&next);
        let (sorted_regular, sorted_not_found) = sort_route_indices(&next.routes);
        self.module = next;
        self.sorted_regular = sorted_regular;
        self.sorted_not_found = sorted_not_found;
        if same_schema {
            HotReloadKind::MarkupOnly
        } else {
            HotReloadKind::SchemaChanged
        }
    }

    pub fn render_component(
        &self,
        component_name: &str,
        props: &IrValue,
        slot_html: Option<&str>,
    ) -> Result<InterpOutput, InterpError> {
        let comp_idx = self
            .module
            .components
            .iter()
            .position(|c| c.name == component_name)
            .ok_or_else(|| InterpError::ComponentNotFound(component_name.to_owned()))?;

        let mut state = self.new_render_state(0, self.module.build_hash);
        if let Some(html) = slot_html {
            let mut render_slot = |st: &mut RenderState<'_>, name: Option<&str>| {
                if name.is_none() {
                    st.html.extend_from_slice(html.as_bytes());
                    Ok(true)
                } else {
                    Ok(false)
                }
            };
            let mut slot_ref: Option<&mut SlotCallback<'_, '_>> = Some(&mut render_slot);
            state.eval_component_with_slot(comp_idx as u32, props, &mut slot_ref)?;
        } else {
            state.eval_component_with_slot(comp_idx as u32, props, &mut None)?;
        }
        Ok(state.finish())
    }

    pub fn render_route_raw(
        &self,
        path: &str,
        props: &IrValue,
        layout_props: Option<&[IrValue]>,
        build_hash: u32,
        layout_key: Option<&str>,
    ) -> Result<(String, Vec<u8>), InterpError> {
        let route = match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )
        .ok_or_else(|| InterpError::RouteNotFound(path.to_owned()))?;

        let mut state = self.new_render_state(0, build_hash);
        if let Some(lprops) = layout_props {
            let layouts: Vec<(u32, &IrValue)> = route
                .layout_indices
                .iter()
                .enumerate()
                .map(|(i, &idx)| (idx, lprops.get(i).unwrap_or(&IrValue::Null)))
                .collect();
            state.eval_layout_chain(&layouts, route.component_idx, props, true, layout_key)?;
        } else {
            state.eval_component_with_slot(route.component_idx, props, &mut None)?;
        }
        Ok(state.finish_raw())
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_route_at_depth(
        &self,
        path: &str,
        props: &IrValue,
        layout_props: &[IrValue],
        skip_layouts: usize,
        wrap_view_root: bool,
        frame_id: u16,
        build_hash: u32,
        layout_key: Option<&str>,
    ) -> Result<(String, Vec<u8>), InterpError> {
        let (html, kbp, _) = self.render_route_at_depth_with_async(
            path,
            props,
            layout_props,
            None,
            skip_layouts,
            wrap_view_root,
            frame_id,
            build_hash,
            layout_key,
        )?;
        Ok((html, kbp))
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub(crate) fn render_route_at_depth_with_async<'a>(
        &'a self,
        path: &str,
        props: &IrValue,
        layout_props: &[IrValue],
        async_slot_props: Option<&'a BTreeMap<u16, IrValue>>,
        skip_layouts: usize,
        wrap_view_root: bool,
        frame_id: u16,
        build_hash: u32,
        layout_key: Option<&str>,
    ) -> Result<(String, Vec<u8>, Vec<(u16, Vec<u8>)>), InterpError> {
        let route = match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )
        .ok_or_else(|| InterpError::RouteNotFound(path.to_owned()))?;

        let base_async_frame_id = u16::try_from(route.layout_indices.len().saturating_add(1))
            .unwrap_or(16)
            .max(16);
        let mut state = self.new_render_state_with_async(
            frame_id,
            base_async_frame_id,
            build_hash,
            async_slot_props,
        );
        if skip_layouts < route.layout_indices.len() {
            let layouts: Vec<(u32, &IrValue)> = route
                .layout_indices
                .iter()
                .enumerate()
                .skip(skip_layouts)
                .map(|(i, &idx)| (idx, layout_props.get(i).unwrap_or(&IrValue::Null)))
                .collect();
            state.eval_layout_chain(
                &layouts,
                route.component_idx,
                props,
                wrap_view_root,
                layout_key,
            )?;
        } else if wrap_view_root {
            state.eval_layout_chain(&[], route.component_idx, props, true, layout_key)?;
        } else {
            state.eval_component_with_slot(route.component_idx, props, &mut None)?;
        }
        Ok(state.finish_with_extra_frames())
    }

    pub fn route_events_csv(&self, path: &str, page_only: bool) -> Option<String> {
        self.route_events_csv_with_async(path, page_only, None)
    }

    pub(crate) fn route_events_csv_with_async(
        &self,
        path: &str,
        page_only: bool,
        async_slot_props: Option<&BTreeMap<u16, IrValue>>,
    ) -> Option<String> {
        let route = match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )?;
        let base_list = if page_only {
            &route.page_events
        } else {
            &route.events
        };
        let mut combined: Vec<&str> = base_list.iter().map(String::as_str).collect();
        if let Some(slots) = async_slot_props
            && !slots.is_empty()
        {
            for task in &self.module.async_tasks {
                if slots.contains_key(&task.slot_id) {
                    for ev in &task.events {
                        if !combined.contains(&ev.as_str()) {
                            combined.push(ev.as_str());
                        }
                    }
                }
            }
        }
        if combined.is_empty() {
            None
        } else {
            Some(combined.join(","))
        }
    }

    fn new_render_state(&self, frame_id: u16, build_hash: u32) -> RenderState<'_> {
        self.new_render_state_with_async(frame_id, 16, build_hash, None)
    }

    fn new_render_state_with_async<'a>(
        &'a self,
        frame_id: u16,
        base_async_frame_id: u16,
        build_hash: u32,
        async_slot_props: Option<&'a BTreeMap<u16, IrValue>>,
    ) -> RenderState<'a> {
        RenderState {
            module: &self.module,
            html: Vec::with_capacity(512),
            kbp: KbpBuilder::new(frame_id, build_hash),
            frame_id,
            base_async_frame_id,
            async_slot_props,
            extra_frames: Vec::new(),
            next_local_node_id: 0,
            depth: 0,
        }
    }
}

fn schema_signature(module: &SsrIrModule) -> Vec<u8> {
    #[derive(Serialize)]
    struct ComponentSig<'a> {
        name: &'a str,
        schema_id: u16,
        props_type: IrType,
        has_slot: bool,
        named_slots: &'a [String],
        prop_sig_fields: &'a [u16],
        handler_props: &'a [String],
    }

    let comp_sigs: Vec<ComponentSig<'_>> = module
        .components
        .iter()
        .map(|c| ComponentSig {
            name: c.name.as_str(),
            schema_id: c.schema_id,
            props_type: c.props_type,
            has_slot: c.has_slot,
            named_slots: c.named_slots.as_slice(),
            prop_sig_fields: c.prop_sig_fields.as_slice(),
            handler_props: c.handler_props.as_slice(),
        })
        .collect();
    serde_json::to_vec(&(
        &module.type_pool,
        &module.structs,
        &module.enums,
        &module.tuples,
        &module.unions,
        &comp_sigs,
        &module.routes,
        &module.rpcs,
        &module.async_tasks,
    ))
    .expect("schema signature serialization is infallible")
}

#[cfg(test)]
mod tests {
    use kelvac_ir::{
        IrAsyncTask, IrComponent, IrExpr, IrFlushPolicy, IrHandlerProp, IrHeadMode, IrRoute,
        IrStructField, IrStructSchema, SsrInstr,
    };

    use super::*;

    #[test]
    fn interp_renders_event_modifiers_and_resolved_async_slots() {
        let module = SsrIrModule {
            module_id: 1,
            build_hash: 0x5566_7788,
            type_pool: Vec::new(),
            structs: vec![
                IrStructSchema {
                    schema_id: 1,
                    name: "EmptyProps".to_owned(),
                    byte_size: 0,
                    align: 1,
                    fields: Vec::new(),
                },
                IrStructSchema {
                    schema_id: 2,
                    name: "SlotProps".to_owned(),
                    byte_size: 16,
                    align: 8,
                    fields: vec![
                        IrStructField {
                            name: "prefix".to_owned(),
                            ty: IrType::Utf8Str,
                            byte_offset: 0,
                        },
                        IrStructField {
                            name: "loaded".to_owned(),
                            ty: IrType::Utf8Str,
                            byte_offset: 8,
                        },
                    ],
                },
            ],
            enums: Vec::new(),
            tuples: Vec::new(),
            unions: Vec::new(),
            components: vec![
                IrComponent {
                    name: "Btn".to_owned(),
                    schema_id: 1,
                    props_type: IrType::Struct(1),
                    locals: Vec::new(),
                    body: vec![
                        SsrInstr::WriteStaticBytes(b"<button".to_vec()),
                        SsrInstr::WriteForwardedActionAttr {
                            event: "click".to_owned(),
                            prop_name: "onTap".to_owned(),
                            modifiers: 2,
                        },
                        SsrInstr::WriteStaticBytes(b">Tap</button>".to_vec()),
                    ],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: vec!["onTap".to_owned()],
                },
                IrComponent {
                    name: "AsyncCard".to_owned(),
                    schema_id: 2,
                    props_type: IrType::Struct(2),
                    locals: Vec::new(),
                    body: vec![
                        SsrInstr::AllocSignal {
                            dst: SigSlotId(0),
                            ty: IrType::Utf8Str,
                            init: IrExpr::Field {
                                base: Box::new(IrExpr::Props),
                                field_idx: 1,
                                ty: IrType::Utf8Str,
                            },
                        },
                        SsrInstr::WriteStaticBytes(b"<span>".to_vec()),
                        SsrInstr::WriteEscapedText {
                            expr: IrExpr::Field {
                                base: Box::new(IrExpr::Props),
                                field_idx: 0,
                                ty: IrType::Utf8Str,
                            },
                            utf16_len_dst: None,
                        },
                        SsrInstr::WriteStaticBytes(b":".to_vec()),
                        SsrInstr::WriteEscapedText {
                            expr: IrExpr::Field {
                                base: Box::new(IrExpr::Props),
                                field_idx: 1,
                                ty: IrType::Utf8Str,
                            },
                            utf16_len_dst: None,
                        },
                        SsrInstr::WriteStaticBytes(b"</span>".to_vec()),
                    ],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
                IrComponent {
                    name: "Page".to_owned(),
                    schema_id: 1,
                    props_type: IrType::Struct(1),
                    locals: Vec::new(),
                    body: vec![
                        SsrInstr::EncodeScope {
                            dst_scope: ScopeSlotId(0),
                            parent_scope: None,
                            schema_id: None,
                            captures: Vec::new(),
                            signals: Vec::new(),
                        },
                        SsrInstr::WriteStaticBytes(b"<form".to_vec()),
                        SsrInstr::WriteActionAttr {
                            event: "submit".to_owned(),
                            chunk_sym: "page#h0".to_owned(),
                            scope: ScopeSlotId(0),
                            mount_node: None,
                            modifiers: 1,
                        },
                        SsrInstr::WriteStaticBytes(b">".to_vec()),
                        SsrInstr::RenderChild {
                            component_idx: 0,
                            props_expr: IrExpr::StructLit {
                                schema_id: 1,
                                fields: Vec::new(),
                            },
                            default_slot: None,
                            named_slots: Vec::new(),
                            prop_signals: Vec::new(),
                            handler_props: vec![IrHandlerProp {
                                prop_name: "onTap".to_owned(),
                                chunk_sym: "page#h1".to_owned(),
                                scope: ScopeSlotId(0),
                                mount_node: None,
                                modifiers: 1,
                            }],
                        },
                        SsrInstr::RenderAsyncBoundary {
                            slot_id: 3,
                            fallback_body: vec![SsrInstr::WriteStaticBytes(b"loading...".to_vec())],
                            task_id: 9,
                            input_args: vec![(
                                "prefix".to_owned(),
                                IrExpr::ConstStr("live".to_owned()),
                            )],
                        },
                        SsrInstr::WriteStaticBytes(b"</form>".to_vec()),
                    ],
                    has_slot: false,
                    named_slots: Vec::new(),
                    prop_sig_fields: Vec::new(),
                    handler_props: Vec::new(),
                },
            ],
            functions: Vec::new(),
            routes: vec![IrRoute {
                path: "/demo".to_owned(),
                component_idx: 2,
                params: Vec::new(),
                flush_policy: IrFlushPolicy::AfterGuard,
                head: IrHeadMode::None,
                layout_head: None,
                layout_indices: Vec::new(),
                layout_params: Vec::new(),
                events: vec!["submit".to_owned()],
                page_events: vec!["submit".to_owned()],
                layout_events: Vec::new(),
                stylesheets: Vec::new(),
                page_async_task_ids: vec![9],
                layout_async_task_ids: Vec::new(),
                layout_async_task_ids_by_depth: Vec::new(),
                cache: None,
                not_found: false,
            }],
            rpcs: Vec::new(),
            async_tasks: vec![IrAsyncTask {
                task_id: 9,
                slot_id: 3,
                name: "AsyncCard".to_owned(),
                component_idx: 1,
                props_type: IrType::Struct(2),
                input_props_type: None,
                loaded_props_type: None,
                events: vec!["click".to_owned()],
            }],
        };

        let interp = IrInterpreter::new(module);

        let (fallback_html, _) = interp
            .render_route_at_depth("/demo", &IrValue::Null, &[], 0, false, 0, 1, None)
            .unwrap();
        assert!(fallback_html.contains("data-kv-submit=\"page#h0|0||1\""));
        assert!(fallback_html.contains("data-kv-click=\"page#h1|0||3\""));
        assert!(fallback_html.contains("<div data-kv-slot=\"3\">loading...</div>"));

        let mut async_slots = BTreeMap::new();
        async_slots.insert(
            3u16,
            IrValue::Struct {
                schema_id: 2,
                fields: vec![
                    ("prefix".to_owned(), IrValue::Str("stale".to_owned())),
                    ("loaded".to_owned(), IrValue::Str("server-data".to_owned())),
                ],
            },
        );
        let (resolved_html, _, extra_frames) = interp
            .render_route_at_depth_with_async(
                "/demo",
                &IrValue::Null,
                &[],
                Some(&async_slots),
                0,
                false,
                0,
                1,
                None,
            )
            .unwrap();
        assert!(
            resolved_html.contains("<div data-kv-slot=\"3\"><span>live:server-data</span></div>")
        );
        assert_eq!(extra_frames.len(), 1);
        assert_eq!(extra_frames[0].0, 19);

        let evs = interp
            .route_events_csv_with_async("/demo", false, Some(&async_slots))
            .unwrap();
        assert_eq!(evs, "submit,click");
    }
}
