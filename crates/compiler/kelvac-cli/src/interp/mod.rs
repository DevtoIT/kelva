mod builtins;
mod eval;
mod kbp;
mod route;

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
        let route = match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )
        .ok_or_else(|| InterpError::RouteNotFound(path.to_owned()))?;

        let mut state = self.new_render_state(frame_id, build_hash);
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
        Ok(state.finish_raw())
    }

    pub fn route_events_csv(&self, path: &str, page_only: bool) -> Option<String> {
        let route = match_sorted_route(
            &self.module.routes,
            &self.sorted_regular,
            &self.sorted_not_found,
            path,
        )?;
        let list = if page_only {
            &route.page_events
        } else {
            &route.events
        };
        if list.is_empty() {
            None
        } else {
            Some(list.join(","))
        }
    }

    fn new_render_state(&self, frame_id: u16, build_hash: u32) -> RenderState<'_> {
        RenderState {
            module: &self.module,
            html: Vec::with_capacity(512),
            kbp: KbpBuilder::new(frame_id, build_hash),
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
