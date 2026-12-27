use std::collections::{BTreeMap, HashSet};

use kelvac_ir::{DiagnosticLevel, PluginDiagnostic, PluginOptions};
use serde::{Deserialize, Serialize};

use crate::rs_codegen::RustNameTable;

pub const RUST_VIEW_ABI_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionTypeSpec {
    Identity,
    BorrowStr,
    BorrowBytes,
    Borrow(Box<Self>),
    IntNarrow(String),
    U32,
    F32,
    U64,
    Usize,
    Isize,
    SystemTime,
    Handle,
    Option(Box<Self>),
    Vec(Box<Self>),
    BTreeMap(Box<Self>, Box<Self>),
    HashMap(Box<Self>, Box<Self>),
    BTreeSet(Box<Self>),
    HashSet(Box<Self>),
    Tuple(Vec<Self>),
    LocalType(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionLocalTypeDef {
    Struct {
        rust_path: String,
        fields: Vec<(String, ActionTypeSpec)>,
    },
    Enum {
        rust_path: String,
        variants: Vec<(String, Vec<(String, ActionTypeSpec)>)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSourceMeta {
    pub kind: String,
    pub path: String,
    pub is_async: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx_index: Option<usize>,
    pub returns_result: bool,
    #[serde(default)]
    pub params: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_specs: Vec<ActionTypeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ret_spec: Option<ActionTypeSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub local_types: BTreeMap<String, ActionLocalTypeDef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CyclicFields {
    #[serde(default)]
    pub struct_fields: Vec<(u16, usize)>,
    #[serde(default)]
    pub enum_variant_fields: Vec<(u16, usize, usize)>,
    #[serde(default)]
    pub union_variants: Vec<(u16, usize)>,
}

impl CyclicFields {
    pub fn struct_field_set(&self) -> HashSet<(u16, usize)> {
        self.struct_fields.iter().copied().collect()
    }

    pub fn enum_field_set(&self) -> HashSet<(u16, usize, usize)> {
        self.enum_variant_fields.iter().copied().collect()
    }

    pub fn union_variant_set(&self) -> HashSet<(u16, usize)> {
        self.union_variants.iter().copied().collect()
    }
}

impl ActionSourceMeta {
    pub fn from_value(value: &serde_json::Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustViewAbi {
    pub abi_version: u32,
    pub file_name: String,
    pub props_module: String,
    pub names: RustNameTable,
    #[serde(default)]
    pub cyclic_fields: CyclicFields,
    #[serde(default)]
    pub rpc_actions: BTreeMap<u32, ActionSourceMeta>,
}

impl RustViewAbi {
    pub fn to_value(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::to_value(self)
    }

    pub fn from_value(value: &serde_json::Value) -> Result<Self, String> {
        let abi = Self::deserialize(value)
            .map_err(|err| format!("invalid RustViewAbi payload: {err}"))?;
        if abi.abi_version != RUST_VIEW_ABI_VERSION {
            return Err(format!(
                "unsupported RustViewAbi version {} (expected {RUST_VIEW_ABI_VERSION})",
                abi.abi_version
            ));
        }
        Ok(abi)
    }
}

pub fn validate_known_options(
    plugin_label: &str,
    options: &PluginOptions,
    allowed_keys: &[&str],
) -> Vec<PluginDiagnostic> {
    let mut diagnostics = Vec::new();
    for key in options.keys() {
        if !allowed_keys.contains(&key.as_str()) {
            diagnostics.push(PluginDiagnostic {
                level: DiagnosticLevel::Error,
                message: format!(
                    "unknown [{plugin_label}] plugin option `{key}` (allowed: {})",
                    allowed_keys.join(", ")
                ),
                source_file: None,
                span_start: None,
                span_end: None,
            });
        }
    }
    diagnostics
}
