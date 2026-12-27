use serde::{Deserialize, Serialize};

use crate::ir::{IrEnumSchema, IrStructSchema, IrType};

pub const MANIFEST_PROTOCOL_VERSION: u32 = 1;
pub const MAX_ENUM_VARIANTS: usize = (u8::MAX as usize) + 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSplitManifest {
    pub protocol_version: u32,
    pub build_hash: u32,
    pub chunk_base: String,
    #[serde(default)]
    pub has_nav: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stylesheet: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stylesheets: Vec<String>,
    #[serde(default)]
    pub structs: Vec<ManifestStructSchema>,
    #[serde(default)]
    pub enums: Vec<ManifestEnumSchema>,
    #[serde(default)]
    pub entries: Vec<ClientChunkEntry>,
    #[serde(default)]
    pub routes: Vec<ClientRouteEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ManifestFieldType {
    Bool,
    I32,
    I64,
    F64,
    Timestamp,
    Slot,
    StructRef { schema_id: u16 },
}

impl ManifestFieldType {
    pub fn from_ir_type(ty: IrType, type_pool: &[IrType]) -> Self {
        match ty {
            IrType::Bool => Self::Bool,
            IrType::I32 => Self::I32,
            IrType::I64 => Self::I64,
            IrType::F64 => Self::F64,
            IrType::Timestamp => Self::Timestamp,
            IrType::Struct(schema_id) => Self::StructRef { schema_id },
            IrType::Option(inner_id) => match type_pool.get(inner_id.0 as usize) {
                Some(&IrType::Struct(schema_id)) => Self::StructRef { schema_id },
                _ => Self::Slot,
            },
            IrType::Unit
            | IrType::Utf8Str
            | IrType::TrustedHtml
            | IrType::Bytes
            | IrType::List(_)
            | IrType::Map(_, _)
            | IrType::Set(_)
            | IrType::Tuple(_)
            | IrType::Union(_)
            | IrType::TaggedEnum(_)
            | IrType::ServerHandle { .. } => Self::Slot,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestStructField {
    pub name: String,
    pub offset: u32,
    pub ty: ManifestFieldType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestStructSchema {
    pub schema_id: u16,
    #[serde(default, skip_serializing)]
    pub name: String,
    pub byte_size: u32,
    #[serde(default)]
    pub fields: Vec<ManifestStructField>,
}

impl ManifestStructSchema {
    pub fn from_ir(schema: &IrStructSchema, type_pool: &[IrType]) -> Self {
        Self {
            schema_id: schema.schema_id,
            name: schema.name.clone(),
            byte_size: schema.byte_size,
            fields: schema
                .fields
                .iter()
                .map(|f| ManifestStructField {
                    name: f.name.clone(),
                    offset: f.byte_offset,
                    ty: ManifestFieldType::from_ir_type(f.ty, type_pool),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEnumVariant {
    pub tag: u8,
    #[serde(default, skip_serializing)]
    pub name: String,
    pub tag_value: String,
    pub byte_size: u32,
    #[serde(default)]
    pub fields: Vec<ManifestStructField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEnumSchema {
    pub schema_id: u16,
    #[serde(default, skip_serializing)]
    pub name: String,
    pub tag_field: String,
    #[serde(default)]
    pub variants: Vec<ManifestEnumVariant>,
}

impl ManifestEnumSchema {
    pub fn try_from_ir(schema: &IrEnumSchema, type_pool: &[IrType]) -> Result<Self, String> {
        if schema.variants.len() > MAX_ENUM_VARIANTS {
            return Err(format!(
                "enum `{}` has {} variants, exceeding the maximum of {MAX_ENUM_VARIANTS} variants",
                schema.name,
                schema.variants.len()
            ));
        }
        Ok(Self::from_ir(schema, type_pool))
    }

    pub fn from_ir(schema: &IrEnumSchema, type_pool: &[IrType]) -> Self {
        Self {
            schema_id: schema.schema_id,
            name: schema.name.clone(),
            tag_field: schema.tag_field.clone(),
            variants: schema
                .variants
                .iter()
                .take(MAX_ENUM_VARIANTS)
                .enumerate()
                .map(|(idx, v)| ManifestEnumVariant {
                    tag: idx as u8,
                    name: v.name.clone(),
                    tag_value: v.tag_value.clone(),
                    byte_size: v.byte_size,
                    fields: v
                        .fields
                        .iter()
                        .map(|f| ManifestStructField {
                            name: f.name.clone(),
                            offset: f.byte_offset,
                            ty: ManifestFieldType::from_ir_type(f.ty, type_pool),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientChunkKind {
    LazyHandler,
    MountHook,
    EffectHook,
    ComputedFn,
    StructuralBlock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRefBinding {
    pub ref_name: String,
    pub node_slot: u32,
    #[serde(default)]
    pub has_user_id: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestStoreBinding {
    pub name: String,
    pub fields: Vec<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestImport {
    pub local: String,
    pub imported: String,
    pub source: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_namespace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestModuleDecl {
    pub span_start: u32,
    pub span_end: u32,
    pub code: String,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientChunkEntry {
    pub chunk_id: String,
    pub symbol: String,
    pub kind: ClientChunkKind,
    pub source_file: String,
    pub span_start: u32,
    pub span_end: u32,
    pub code: String,
    #[serde(default)]
    pub captured_signals: Vec<u16>,
    #[serde(default)]
    pub captured_locals: Vec<String>,
    #[serde(default)]
    pub signal_names: Vec<String>,
    #[serde(default)]
    pub store_bindings: Vec<ManifestStoreBinding>,
    #[serde(default)]
    pub imports: Vec<ManifestImport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_decls: Vec<ManifestModuleDecl>,
    #[serde(default)]
    pub ref_bindings: Vec<ClientRefBinding>,
    pub uses_mount_scope: bool,
    pub is_async: bool,
    #[serde(default)]
    pub uses_kbp_runtime: bool,
    #[serde(default)]
    pub needs_complex_kbp: bool,
    #[serde(default)]
    pub needs_schemas: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRouteEntry {
    pub path: String,
    pub component: String,
    pub source_file: String,
    #[serde(default)]
    pub layouts: Vec<String>,
    #[serde(default)]
    pub layout_files: Vec<String>,
    #[serde(default)]
    pub component_files: Vec<String>,
    #[serde(default)]
    pub mount_chunks: Vec<String>,
    #[serde(default)]
    pub layout_chunks: Vec<String>,
    #[serde(default)]
    pub page_chunks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stylesheets: Vec<String>,
    pub not_found: bool,
}
