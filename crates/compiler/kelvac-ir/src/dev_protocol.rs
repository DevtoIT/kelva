use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const DEV_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrValue {
    Null,
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    Str(String),
    Bytes(Vec<u8>),
    Timestamp(i64),
    List(Vec<Self>),
    Map(Vec<(Self, Self)>),
    Set(Vec<Self>),
    Tuple(Vec<Self>),
    Struct {
        schema_id: u16,
        fields: Vec<(String, Self)>,
    },
    Enum {
        schema_id: u16,
        variant: String,
        fields: Vec<(String, Self)>,
    },
    Handle {
        stateless: bool,
        bytes: Vec<u8>,
    },
}

const fn default_dev_protocol_version() -> u32 {
    DEV_PROTOCOL_VERSION
}

const fn default_status_ok() -> u16 {
    200
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevPropsPayload {
    #[serde(default = "default_dev_protocol_version")]
    pub protocol_version: u32,
    #[serde(default)]
    pub route_path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub head_html: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_header: Option<String>,
    #[serde(default)]
    pub build_hash: u32,
    #[serde(default = "default_status_ok")]
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_header: Option<String>,
    pub props: IrValue,
    #[serde(default)]
    pub layout_props: Vec<IrValue>,
    #[serde(default)]
    pub async_slot_props: BTreeMap<u16, IrValue>,
}
