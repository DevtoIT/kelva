use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

pub use kelva_kbp::format::{
    escape_html_bytes, try_utf16_len as try_utf16_code_units, utf16_len as utf16_code_units,
    write_escaped as write_escaped_html,
};

macro_rules! define_slot_id {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(
                Debug,
                Clone,
                Copy,
                PartialEq,
                Eq,
                PartialOrd,
                Ord,
                Hash,
                Serialize,
                Deserialize,
            )]
            #[serde(transparent)]
            pub struct $name(pub u32);
        )+
    };
}

define_slot_id!(
    LocalId,
    NodeSlotId,
    SigSlotId,
    ScopeSlotId,
    TextRunSlotId,
    PureFnId,
    TypeId,
);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SsrIrModule {
    pub module_id: u32,
    #[serde(default)]
    pub build_hash: u32,
    #[serde(default)]
    pub type_pool: Vec<IrType>,
    #[serde(default)]
    pub structs: Vec<IrStructSchema>,
    #[serde(default)]
    pub enums: Vec<IrEnumSchema>,
    #[serde(default)]
    pub tuples: Vec<IrTupleSchema>,
    #[serde(default)]
    pub unions: Vec<IrUnionSchema>,
    #[serde(default)]
    pub functions: Vec<IrFunction>,
    #[serde(default)]
    pub components: Vec<IrComponent>,
    #[serde(default)]
    pub routes: Vec<IrRoute>,
    #[serde(default)]
    pub rpcs: Vec<IrRpcEndpoint>,
    #[serde(default)]
    pub async_tasks: Vec<IrAsyncTask>,
}

impl SsrIrModule {
    pub fn compute_build_hash(&self, manifest_json: &[u8]) -> u32 {
        #[derive(Serialize)]
        struct ComponentBuildMeta<'a> {
            name: &'a str,
            schema_id: u16,
            props_type: IrType,
            has_slot: bool,
            named_slots: &'a [String],
            prop_sig_fields: &'a [u16],
            handler_props: &'a [String],
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"KLVA-BUILD-V1\0");

        let component_schemas: Vec<ComponentBuildMeta<'_>> = self
            .components
            .iter()
            .map(|c| ComponentBuildMeta {
                name: c.name.as_str(),
                schema_id: c.schema_id,
                props_type: c.props_type,
                has_slot: c.has_slot,
                named_slots: c.named_slots.as_slice(),
                prop_sig_fields: c.prop_sig_fields.as_slice(),
                handler_props: c.handler_props.as_slice(),
            })
            .collect();

        let schema_bytes = serde_json::to_vec(&(
            self.module_id,
            &self.type_pool,
            &self.structs,
            &self.enums,
            &self.tuples,
            &self.unions,
            &component_schemas,
            &self.routes,
            &self.rpcs,
            &self.async_tasks,
        ))
        .expect("schema serialization is infallible");

        hasher.update(&(schema_bytes.len() as u64).to_le_bytes());
        hasher.update(&schema_bytes);
        hasher.update(&(manifest_json.len() as u64).to_le_bytes());
        hasher.update(manifest_json);

        let digest = hasher.finalize();
        let bytes = digest.as_bytes();
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    pub fn resolve_type(&self, id: TypeId) -> Option<IrType> {
        self.type_pool.get(id.0 as usize).copied()
    }

    pub fn resolve_struct(&self, schema_id: u16) -> Option<&IrStructSchema> {
        lookup_by_schema_id(&self.structs, schema_id, |s| s.schema_id)
    }

    pub fn resolve_enum(&self, schema_id: u16) -> Option<&IrEnumSchema> {
        lookup_by_schema_id(&self.enums, schema_id, |e| e.schema_id)
    }

    pub fn resolve_tuple(&self, schema_id: u16) -> Option<&IrTupleSchema> {
        lookup_by_schema_id(&self.tuples, schema_id, |t| t.schema_id)
    }

    pub fn resolve_union(&self, schema_id: u16) -> Option<&IrUnionSchema> {
        lookup_by_schema_id(&self.unions, schema_id, |u| u.schema_id)
    }

    pub fn collect_reachable_types(
        &self,
        seeds: impl IntoIterator<Item = IrType>,
        seed_structs: impl IntoIterator<Item = u16>,
    ) -> ReachableTypes {
        let mut reachable = ReachableTypes::default();
        let mut queue: VecDeque<IrType> = seeds.into_iter().collect();
        for sid in seed_structs {
            if reachable.structs.insert(sid)
                && let Some(s) = self.resolve_struct(sid)
            {
                for f in &s.fields {
                    queue.push_back(f.ty);
                }
            }
        }

        while let Some(ty) = queue.pop_front() {
            match ty {
                IrType::Struct(sid) => {
                    if reachable.structs.insert(sid)
                        && let Some(s) = self.resolve_struct(sid)
                    {
                        for f in &s.fields {
                            queue.push_back(f.ty);
                        }
                    }
                }
                IrType::ServerHandle { schema_id: sid, .. } => {
                    reachable.has_server_handle = true;
                    if reachable.structs.insert(sid)
                        && let Some(s) = self.resolve_struct(sid)
                    {
                        for f in &s.fields {
                            queue.push_back(f.ty);
                        }
                    }
                }
                IrType::TaggedEnum(eid) => {
                    if reachable.enums.insert(eid)
                        && let Some(e) = self.resolve_enum(eid)
                    {
                        for v in &e.variants {
                            for f in &v.fields {
                                queue.push_back(f.ty);
                            }
                        }
                    }
                }
                IrType::Option(tid) | IrType::List(tid) | IrType::Set(tid) => {
                    if let Some(inner) = self.resolve_type(tid) {
                        queue.push_back(inner);
                    }
                }
                IrType::Map(k, v) => {
                    if let Some(kt) = self.resolve_type(k) {
                        queue.push_back(kt);
                    }
                    if let Some(vt) = self.resolve_type(v) {
                        queue.push_back(vt);
                    }
                }
                IrType::Tuple(tid) => {
                    if reachable.tuples.insert(tid)
                        && let Some(t) = self.resolve_tuple(tid)
                    {
                        for &eid in &t.elements {
                            if let Some(et) = self.resolve_type(eid) {
                                queue.push_back(et);
                            }
                        }
                    }
                }
                IrType::Union(uid) => {
                    if reachable.unions.insert(uid)
                        && let Some(u) = self.resolve_union(uid)
                    {
                        for &vid in &u.variants {
                            if let Some(vt) = self.resolve_type(vid) {
                                queue.push_back(vt);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        reachable
    }
}

#[derive(Debug, Default)]
pub struct ReachableTypes {
    pub structs: HashSet<u16>,
    pub enums: HashSet<u16>,
    pub tuples: HashSet<u16>,
    pub unions: HashSet<u16>,
    pub has_server_handle: bool,
}

fn lookup_by_schema_id<T>(slice: &[T], schema_id: u16, id_of: impl Fn(&T) -> u16) -> Option<&T> {
    if let Some(idx) = (schema_id as usize).checked_sub(1)
        && let Some(item) = slice.get(idx)
        && id_of(item) == schema_id
    {
        return Some(item);
    }
    if let Some(item) = slice.get(schema_id as usize)
        && id_of(item) == schema_id
    {
        return Some(item);
    }
    if let Ok(idx) = slice.binary_search_by_key(&schema_id, &id_of) {
        return slice.get(idx);
    }
    slice.iter().find(|item| id_of(item) == schema_id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrStructSchema {
    pub schema_id: u16,
    pub name: String,
    pub byte_size: u32,
    pub align: u32,
    pub fields: Vec<IrStructField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrStructField {
    pub name: String,
    pub ty: IrType,
    pub byte_offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrEnumSchema {
    pub schema_id: u16,
    pub name: String,
    pub tag_field: String,
    pub variants: Vec<IrEnumVariant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrEnumVariant {
    pub name: String,
    pub tag_value: String,
    pub byte_size: u32,
    pub align: u32,
    pub fields: Vec<IrStructField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrTupleSchema {
    pub schema_id: u16,
    pub elements: Vec<TypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrUnionSchema {
    pub schema_id: u16,
    pub name: String,
    pub variants: Vec<TypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrParam {
    pub local: LocalId,
    pub name: String,
    pub ty: IrType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrPureStmt {
    Let {
        dst: LocalId,
        ty: IrType,
        expr: IrExpr,
    },
    Assign {
        dst: LocalId,
        expr: IrExpr,
    },
    If {
        cond: IrExpr,
        then_body: Vec<Self>,
        else_body: Vec<Self>,
    },
    While {
        cond: IrExpr,
        body: Vec<Self>,
    },
    ForEach {
        item_var: LocalId,
        item_ty: IrType,
        iter: IrExpr,
        body: Vec<Self>,
    },
    Break,
    Continue,
    Return(IrExpr),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrFunction {
    pub id: PureFnId,
    pub name: String,
    pub params: Vec<IrParam>,
    pub ret_ty: IrType,
    pub locals: Vec<(LocalId, IrType)>,
    pub body: Vec<IrPureStmt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrComponent {
    pub name: String,
    pub schema_id: u16,
    pub props_type: IrType,
    pub locals: Vec<(LocalId, IrType)>,
    pub body: Vec<SsrInstr>,
    #[serde(default)]
    pub has_slot: bool,
    #[serde(default)]
    pub named_slots: Vec<String>,
    #[serde(default)]
    pub prop_sig_fields: Vec<u16>,
    #[serde(default)]
    pub handler_props: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IrFlushPolicy {
    #[default]
    AfterGuard,
    ImmediateHead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrRouteParam {
    pub name: String,
    #[serde(default)]
    pub catch_all: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrStaticHead {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meta: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meta_properties: Vec<(String, String)>,
}

impl IrStaticHead {
    pub fn is_empty(&self) -> bool {
        self.title.is_empty()
            && self.description.is_none()
            && self.canonical.is_none()
            && self.meta.is_empty()
            && self.meta_properties.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum IrHeadMode {
    #[default]
    None,
    Static {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canonical: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        meta: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        meta_properties: Vec<(String, String)>,
    },
    Dynamic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IrCacheScope {
    Public,
    Private,
    NoStore,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct IrRouteCache {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s_max_age: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_while_revalidate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ttl: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<IrCacheScope>,
}

impl IrRouteCache {
    pub const fn is_empty(&self) -> bool {
        self.max_age.is_none()
            && self.s_max_age.is_none()
            && self.stale_while_revalidate.is_none()
            && self.client_ttl.is_none()
            && self.scope.is_none()
    }

    pub fn format_cache_control(&self) -> Option<String> {
        if self.scope == Some(IrCacheScope::NoStore) {
            return Some("no-store".to_owned());
        }
        let has_http_ttl = self.max_age.is_some()
            || self.s_max_age.is_some()
            || self.stale_while_revalidate.is_some();
        let mut parts = Vec::new();
        match self.scope {
            Some(IrCacheScope::Public) => parts.push("public".to_owned()),
            Some(IrCacheScope::Private) => parts.push("private".to_owned()),
            Some(IrCacheScope::NoStore) => unreachable!(),
            None if has_http_ttl => parts.push("public".to_owned()),
            None => {}
        }
        if let Some(ma) = self.max_age {
            parts.push(format!("max-age={ma}"));
        }
        if let Some(sma) = self.s_max_age {
            parts.push(format!("s-maxage={sma}"));
        }
        if let Some(swr) = self.stale_while_revalidate {
            parts.push(format!("stale-while-revalidate={swr}"));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(", "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrRoute {
    pub path: String,
    pub component_idx: u32,
    pub layout_indices: Vec<u32>,
    pub not_found: bool,
    pub flush_policy: IrFlushPolicy,
    #[serde(default)]
    pub head: IrHeadMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_head: Option<IrStaticHead>,
    #[serde(default)]
    pub params: Vec<IrRouteParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout_params: Vec<Vec<IrRouteParam>>,
    #[serde(default)]
    pub page_async_task_ids: Vec<u32>,
    #[serde(default)]
    pub layout_async_task_ids: Vec<u32>,
    #[serde(default)]
    pub layout_async_task_ids_by_depth: Vec<Vec<u32>>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub page_events: Vec<String>,
    #[serde(default)]
    pub layout_events: Vec<Vec<String>>,
    #[serde(default)]
    pub stylesheets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<IrRouteCache>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrAsyncTask {
    pub task_id: u32,
    pub slot_id: u16,
    pub name: String,
    pub component_idx: u32,
    pub props_type: IrType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_props_type: Option<IrType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_props_type: Option<IrType>,
    #[serde(default)]
    pub events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrRpcEndpoint {
    pub rpc_id: u32,
    pub name: String,
    pub source_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_symbol: Option<String>,
    pub params: Vec<(String, IrType)>,
    pub ret_ty: IrType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IrType {
    Unit,
    Bool,
    I32,
    I64,
    F64,
    Utf8Str,
    TrustedHtml,
    Bytes,
    Timestamp,
    Option(TypeId),
    List(TypeId),
    Map(TypeId, TypeId),
    Set(TypeId),
    Tuple(u16),
    Union(u16),
    Struct(u16),
    TaggedEnum(u16),
    ServerHandle { schema_id: u16, stateless: bool },
}

impl IrType {
    pub const fn is_numeric(self) -> bool {
        matches!(self, Self::I32 | Self::I64 | Self::F64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinOpKind {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnaryOpKind {
    Neg,
    Not,
    BitNot,
    Trunc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuiltinOp {
    StrTrim,
    StrTrimStart,
    StrTrimEnd,
    StrToLowerCase,
    StrToUpperCase,
    StrIncludes,
    StrStartsWith,
    StrEndsWith,
    StrSlice,
    StrReplace,
    StrSplit,
    EncodeUriComponent,
    ArrJoin,
    ArrIncludes,
    ArrSlice,
    ArrAt,
    MathFloor,
    MathCeil,
    MathRound,
    MathAbs,
    MathMin,
    MathMax,
    ToNumber,
    ToString,
    ToBoolean,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrExpr {
    ConstNull,
    ConstBool(bool),
    ConstI32(i32),
    ConstI64(i64),
    ConstF64(f64),
    ConstStr(String),
    Props,
    Field {
        base: Box<Self>,
        field_idx: u16,
        ty: IrType,
    },
    Local(LocalId),
    Cast {
        expr: Box<Self>,
        target_ty: IrType,
    },
    BinOp {
        op: BinOpKind,
        lhs: Box<Self>,
        rhs: Box<Self>,
        ty: IrType,
    },
    UnaryOp {
        op: UnaryOpKind,
        expr: Box<Self>,
        ty: IrType,
    },
    FormatFixed {
        val: Box<Self>,
        digits: u8,
    },
    StrConcat(Vec<Self>),
    CollectionLen(Box<Self>),
    IsSome(Box<Self>),
    PureCall {
        fn_id: PureFnId,
        args: Vec<Self>,
        ret_ty: IrType,
    },
    StructLit {
        schema_id: u16,
        fields: Vec<Self>,
    },
    ToBool(Box<Self>),
    NullishCoalesce {
        lhs: Box<Self>,
        rhs: Box<Self>,
        ty: IrType,
    },
    Ternary {
        cond: Box<Self>,
        then_expr: Box<Self>,
        else_expr: Box<Self>,
        ty: IrType,
    },
    OptionalField {
        base: Box<Self>,
        field_idx: u16,
        ty: IrType,
    },
    OptionalIndex {
        base: Box<Self>,
        index: Box<Self>,
        ty: IrType,
    },
    ListLit {
        items: Vec<Self>,
        ty: IrType,
    },
    Index {
        base: Box<Self>,
        index: Box<Self>,
        ty: IrType,
    },
    TypeOf(Box<Self>),
    CallBuiltin {
        op: BuiltinOp,
        args: Vec<Self>,
        ret_ty: IrType,
    },
}

impl IrExpr {
    pub fn infer_type<S1: BuildHasher, S2: BuildHasher, S3: BuildHasher>(
        &self,
        props_type: IrType,
        structs: &HashMap<u16, &IrStructSchema, S1>,
        functions: &HashMap<PureFnId, &IrFunction, S2>,
        local_types: &HashMap<LocalId, IrType, S3>,
    ) -> Option<IrType> {
        match self {
            Self::ConstNull => None,
            Self::ConstBool(_) | Self::IsSome(_) | Self::ToBool(_) => Some(IrType::Bool),
            Self::ConstI32(_) | Self::CollectionLen(_) => Some(IrType::I32),
            Self::ConstI64(_) => Some(IrType::I64),
            Self::ConstF64(_) => Some(IrType::F64),
            Self::ConstStr(_) | Self::FormatFixed { .. } | Self::StrConcat(_) | Self::TypeOf(_) => {
                Some(IrType::Utf8Str)
            }
            Self::Props => Some(props_type),
            Self::Local(id) => local_types.get(id).copied(),
            Self::Cast { expr, target_ty } => (target_ty.is_numeric()
                && expr
                    .infer_type(props_type, structs, functions, local_types)
                    .is_some_and(IrType::is_numeric))
            .then_some(*target_ty),
            Self::Field {
                base,
                field_idx,
                ty,
            } => {
                let IrType::Struct(schema_id) =
                    base.infer_type(props_type, structs, functions, local_types)?
                else {
                    return None;
                };
                let schema = structs.get(&schema_id)?;
                let field = schema.fields.get(usize::from(*field_idx))?;
                (field.ty == *ty).then_some(field.ty)
            }
            Self::BinOp { op, lhs, rhs, ty } => match op {
                BinOpKind::Eq
                | BinOpKind::Ne
                | BinOpKind::Lt
                | BinOpKind::Le
                | BinOpKind::Gt
                | BinOpKind::Ge => (*ty == IrType::Bool).then_some(IrType::Bool),
                BinOpKind::And | BinOpKind::Or => Some(*ty),
                BinOpKind::Add
                | BinOpKind::Sub
                | BinOpKind::Mul
                | BinOpKind::Div
                | BinOpKind::Rem
                | BinOpKind::Pow
                | BinOpKind::BitAnd
                | BinOpKind::BitOr
                | BinOpKind::BitXor
                | BinOpKind::Shl
                | BinOpKind::Shr
                | BinOpKind::UShr => {
                    if ty.is_numeric()
                        && lhs
                            .infer_type(props_type, structs, functions, local_types)
                            .is_some_and(IrType::is_numeric)
                        && rhs
                            .infer_type(props_type, structs, functions, local_types)
                            .is_some_and(IrType::is_numeric)
                    {
                        Some(*ty)
                    } else if matches!(op, BinOpKind::Add) && *ty == IrType::Utf8Str {
                        Some(IrType::Utf8Str)
                    } else {
                        None
                    }
                }
            },
            Self::UnaryOp { op, expr, ty } => match op {
                UnaryOpKind::Not => (*ty == IrType::Bool
                    && expr.infer_type(props_type, structs, functions, local_types)
                        == Some(IrType::Bool))
                .then_some(IrType::Bool),
                UnaryOpKind::Neg | UnaryOpKind::BitNot | UnaryOpKind::Trunc => (ty.is_numeric()
                    && expr
                        .infer_type(props_type, structs, functions, local_types)
                        .is_some_and(IrType::is_numeric))
                .then_some(*ty),
            },
            Self::PureCall { fn_id, ret_ty, .. } => {
                let func = functions.get(fn_id)?;
                (func.ret_ty == *ret_ty).then_some(func.ret_ty)
            }
            Self::StructLit { schema_id, .. } => Some(IrType::Struct(*schema_id)),
            Self::NullishCoalesce { ty, .. }
            | Self::Ternary { ty, .. }
            | Self::OptionalField { ty, .. }
            | Self::OptionalIndex { ty, .. }
            | Self::ListLit { ty, .. }
            | Self::Index { ty, .. }
            | Self::CallBuiltin { ret_ty: ty, .. } => Some(*ty),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextSegLen {
    StaticUtf16(u16),
    DynamicUtf16(LocalId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttrBindKind {
    Attr,
    BoolAttr,
    ClassToggle,
    StyleProp,
}

impl AttrBindKind {
    pub const fn wire_kind(self) -> u8 {
        match self {
            Self::Attr => 0x02,
            Self::BoolAttr => 0x03,
            Self::ClassToggle => 0x04,
            Self::StyleProp => 0x05,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IrBindTarget {
    TextFull {
        node: NodeSlotId,
    },
    TextPart {
        run: TextRunSlotId,
        part_idx: u16,
    },
    Attr {
        node: NodeSlotId,
        name: String,
        kind: AttrBindKind,
    },
    StructuralBlock {
        anchor_node: NodeSlotId,
        block_sym: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrHandlerProp {
    pub prop_name: String,
    pub chunk_sym: String,
    pub scope: ScopeSlotId,
    pub mount_node: Option<NodeSlotId>,
    #[serde(default)]
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SsrInstr {
    Let {
        dst: LocalId,
        ty: IrType,
        expr: IrExpr,
    },
    Assign {
        dst: LocalId,
        expr: IrExpr,
    },
    AllocNodeId {
        dst: NodeSlotId,
    },
    KeepNodeRef {
        node: NodeSlotId,
        ref_name: String,
    },
    AllocSignal {
        dst: SigSlotId,
        ty: IrType,
        init: IrExpr,
    },
    RegisterComputed {
        target_sig: SigSlotId,
        fn_sym: String,
        deps: Vec<SigSlotId>,
    },
    EncodeScope {
        dst_scope: ScopeSlotId,
        parent_scope: Option<ScopeSlotId>,
        schema_id: Option<u16>,
        captures: Vec<IrExpr>,
        signals: Vec<SigSlotId>,
    },
    AllocTextRun {
        dst_run: TextRunSlotId,
        node: NodeSlotId,
        child_idx: u16,
        seg_lens: Vec<TextSegLen>,
    },
    BindDom {
        sig: SigSlotId,
        target: IrBindTarget,
    },
    BindPropDom {
        prop_field_idx: u16,
        target: IrBindTarget,
    },
    WriteStaticBytes(Vec<u8>),
    WriteNodeIdAttr {
        node: NodeSlotId,
        has_user_id: bool,
    },
    WriteMountAttr {
        node: NodeSlotId,
        mount_syms: Vec<String>,
        scope: ScopeSlotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
    },
    WriteIslandAttr {
        chunk_sym: String,
        scope: ScopeSlotId,
        trigger: String,
    },
    WriteActionAttr {
        event: String,
        chunk_sym: String,
        scope: ScopeSlotId,
        mount_node: Option<NodeSlotId>,
        #[serde(default)]
        modifiers: u8,
    },
    WriteForwardedActionAttr {
        event: String,
        prop_name: String,
        #[serde(default)]
        modifiers: u8,
    },
    WriteNumber {
        expr: IrExpr,
        ty: IrType,
    },
    WriteEscapedText {
        expr: IrExpr,
        utf16_len_dst: Option<LocalId>,
    },
    WriteTrustedHtml(IrExpr),
    WriteDynamicAttrs {
        expr: IrExpr,
    },
    OpenDynamicTag {
        tag_expr: IrExpr,
    },
    CloseDynamicTag {
        tag_expr: IrExpr,
    },
    If {
        cond: IrExpr,
        then_body: Vec<Self>,
        else_body: Vec<Self>,
    },
    ForEach {
        item_var: LocalId,
        item_ty: IrType,
        iter: IrExpr,
        body: Vec<Self>,
    },
    RenderChild {
        component_idx: u32,
        props_expr: IrExpr,
        #[serde(default)]
        default_slot: Option<Vec<Self>>,
        #[serde(default)]
        named_slots: Vec<(String, Vec<Self>)>,
        #[serde(default)]
        prop_signals: Vec<(u16, SigSlotId)>,
        #[serde(default)]
        handler_props: Vec<IrHandlerProp>,
    },
    RenderSlot {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        fallback: Vec<Self>,
    },
    RenderAsyncBoundary {
        slot_id: u16,
        fallback_body: Vec<Self>,
        task_id: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        input_args: Vec<(String, IrExpr)>,
    },
}

impl SsrInstr {
    pub fn visit_children<'a>(&'a self, mut f: impl FnMut(&'a [Self])) {
        match self {
            Self::If {
                then_body,
                else_body,
                ..
            } => {
                f(then_body);
                f(else_body);
            }
            Self::ForEach { body, .. } => f(body),
            Self::RenderAsyncBoundary { fallback_body, .. } => f(fallback_body),
            Self::RenderSlot { fallback, .. } => f(fallback),
            Self::RenderChild {
                default_slot,
                named_slots,
                ..
            } => {
                if let Some(body) = default_slot {
                    f(body);
                }
                for (_, body) in named_slots {
                    f(body);
                }
            }
            _ => {}
        }
    }

    pub fn visit_children_mut(&mut self, mut f: impl FnMut(&mut Vec<Self>)) {
        match self {
            Self::If {
                then_body,
                else_body,
                ..
            } => {
                f(then_body);
                f(else_body);
            }
            Self::ForEach { body, .. } => f(body),
            Self::RenderAsyncBoundary { fallback_body, .. } => f(fallback_body),
            Self::RenderSlot { fallback, .. } => f(fallback),
            Self::RenderChild {
                default_slot,
                named_slots,
                ..
            } => {
                if let Some(body) = default_slot {
                    f(body);
                }
                for (_, body) in named_slots {
                    f(body);
                }
            }
            _ => {}
        }
    }
}
