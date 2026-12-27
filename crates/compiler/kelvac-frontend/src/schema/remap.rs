use std::collections::{HashMap, HashSet};

use kelvac_ir::{
    IrEnumSchema, IrEnumVariant, IrRpcEndpoint, IrStructField, IrStructSchema, IrTupleSchema,
    IrType, IrUnionSchema, MAX_ENUM_VARIANTS, TypeId,
};

use crate::diag::FrontendDiagnostic;

use super::SchemaRegistry;

pub(super) struct SchemaRemapper<'r, 'a> {
    pub(super) registry: &'r mut SchemaRegistry<'a>,
    pub(super) src_type_pool: &'r [IrType],
    pub(super) struct_id_map: HashMap<u16, u16>,
    pub(super) enum_id_map: HashMap<u16, u16>,
    pub(super) tuple_id_map: HashMap<u16, u16>,
    pub(super) union_id_map: HashMap<u16, u16>,
    pub(super) type_id_map: HashMap<TypeId, TypeId>,
    pub(super) visiting: HashSet<TypeId>,
    pub(super) source_file: String,
    pub(super) diagnostics: &'r mut Vec<FrontendDiagnostic>,
}

impl SchemaRemapper<'_, '_> {
    fn remap_fields(&mut self, fields: &[IrStructField]) -> Vec<IrStructField> {
        fields
            .iter()
            .map(|f| IrStructField {
                name: f.name.clone(),
                ty: self.remap_type(f.ty),
                byte_offset: f.byte_offset,
            })
            .collect()
    }

    fn remap_type(&mut self, ty: IrType) -> IrType {
        match ty {
            IrType::Unit
            | IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::F64
            | IrType::Utf8Str
            | IrType::TrustedHtml
            | IrType::Bytes
            | IrType::Timestamp
            | IrType::ServerHandle { .. } => ty,
            IrType::Struct(sid) => IrType::Struct(*self.struct_id_map.get(&sid).unwrap_or(&sid)),
            IrType::TaggedEnum(sid) => {
                IrType::TaggedEnum(*self.enum_id_map.get(&sid).unwrap_or(&sid))
            }
            IrType::Tuple(sid) => IrType::Tuple(*self.tuple_id_map.get(&sid).unwrap_or(&sid)),
            IrType::Union(sid) => IrType::Union(*self.union_id_map.get(&sid).unwrap_or(&sid)),
            IrType::Option(tid) => IrType::Option(self.remap_type_id(tid)),
            IrType::List(tid) => IrType::List(self.remap_type_id(tid)),
            IrType::Set(tid) => IrType::Set(self.remap_type_id(tid)),
            IrType::Map(k, v) => {
                let nk = self.remap_type_id(k);
                let nv = self.remap_type_id(v);
                IrType::Map(nk, nv)
            }
        }
    }

    fn remap_type_id(&mut self, old_id: TypeId) -> TypeId {
        if let Some(&mapped) = self.type_id_map.get(&old_id) {
            return mapped;
        }
        if !self.visiting.insert(old_id) {
            self.diagnostics.push(FrontendDiagnostic::file_error(
                self.source_file.clone(),
                "E0201",
                format!(
                    "cyclic type reference (type pool index {}) is not supported in discovered boundary schemas",
                    old_id.0
                ),
            ));
            return self.registry.intern_type(IrType::Unit);
        }
        let remapped = if let Some(&inner) = self.src_type_pool.get(old_id.0 as usize) {
            self.remap_type(inner)
        } else {
            self.diagnostics.push(FrontendDiagnostic::file_error(
                self.source_file.clone(),
                "E0201",
                format!(
                    "out-of-bounds type pool index {} in discovered boundary schema",
                    old_id.0
                ),
            ));
            IrType::Unit
        };
        self.visiting.remove(&old_id);
        let new_id = self.registry.intern_type(remapped);
        self.type_id_map.insert(old_id, new_id);
        new_id
    }
}

impl SchemaRegistry<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn merge_discovered(
        &mut self,
        src_type_pool: &[IrType],
        src_structs: &[IrStructSchema],
        src_enums: &[IrEnumSchema],
        src_tuples: &[IrTupleSchema],
        src_unions: &[IrUnionSchema],
        src_rpcs: &[IrRpcEndpoint],
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Vec<IrRpcEndpoint> {
        if src_rpcs.is_empty()
            && src_structs.is_empty()
            && src_enums.is_empty()
            && src_tuples.is_empty()
            && src_unions.is_empty()
        {
            return Vec::new();
        }

        let fallback_file = src_rpcs
            .first()
            .map_or_else(|| "<discovered>".to_owned(), |r| r.source_file.clone());

        let needed = src_structs
            .len()
            .saturating_add(src_enums.len())
            .saturating_add(src_tuples.len())
            .saturating_add(src_unions.len());
        if needed > self.remaining_schema_ids() {
            diagnostics.push(FrontendDiagnostic::file_error(
                fallback_file,
                "E0201",
                "schema ID limit exceeded while merging discovered schemas (maximum 65,534 boundary schemas per build)",
            ));
            return Vec::new();
        }

        for e in src_enums {
            if e.variants.len() > MAX_ENUM_VARIANTS {
                diagnostics.push(FrontendDiagnostic::file_error(
                    fallback_file.clone(),
                    "E0201",
                    format!(
                        "enum `{}` has {} variants, exceeding the maximum of {MAX_ENUM_VARIANTS} variants",
                        e.name,
                        e.variants.len()
                    ),
                ));
            }
        }

        let mut struct_id_map: HashMap<u16, u16> = HashMap::with_capacity(src_structs.len());
        for s in src_structs {
            let new_sid = self.alloc_schema_id();
            struct_id_map.insert(s.schema_id, new_sid);
        }

        let mut enum_id_map: HashMap<u16, u16> = HashMap::with_capacity(src_enums.len());
        for e in src_enums {
            let new_sid = self.alloc_schema_id();
            enum_id_map.insert(e.schema_id, new_sid);
        }

        let mut tuple_id_map: HashMap<u16, u16> = HashMap::with_capacity(src_tuples.len());
        for t in src_tuples {
            let new_sid = self.alloc_schema_id();
            tuple_id_map.insert(t.schema_id, new_sid);
        }

        let mut union_id_map: HashMap<u16, u16> = HashMap::with_capacity(src_unions.len());
        for u in src_unions {
            let new_sid = self.alloc_schema_id();
            union_id_map.insert(u.schema_id, new_sid);
        }

        let mut remapper = SchemaRemapper {
            registry: self,
            src_type_pool,
            struct_id_map,
            enum_id_map,
            tuple_id_map,
            union_id_map,
            type_id_map: HashMap::new(),
            visiting: HashSet::new(),
            source_file: fallback_file.clone(),
            diagnostics,
        };

        for s in src_structs {
            let new_sid = remapper.struct_id_map[&s.schema_id];
            let fields = remapper.remap_fields(&s.fields);
            remapper.registry.structs.push(IrStructSchema {
                schema_id: new_sid,
                name: s.name.clone(),
                byte_size: s.byte_size,
                align: s.align,
                fields,
            });
        }

        for e in src_enums {
            let new_sid = remapper.enum_id_map[&e.schema_id];
            let variants = e
                .variants
                .iter()
                .take(MAX_ENUM_VARIANTS)
                .map(|v| IrEnumVariant {
                    name: v.name.clone(),
                    tag_value: v.tag_value.clone(),
                    byte_size: v.byte_size,
                    align: v.align,
                    fields: remapper.remap_fields(&v.fields),
                })
                .collect();
            remapper.registry.enums.push(IrEnumSchema {
                schema_id: new_sid,
                name: e.name.clone(),
                tag_field: e.tag_field.clone(),
                variants,
            });
        }

        for t in src_tuples {
            let new_sid = remapper.tuple_id_map[&t.schema_id];
            let elements: Vec<TypeId> = t
                .elements
                .iter()
                .map(|&tid| remapper.remap_type_id(tid))
                .collect();
            remapper
                .registry
                .tuple_cache
                .entry(elements.clone())
                .or_insert(new_sid);
            remapper.registry.tuples.push(IrTupleSchema {
                schema_id: new_sid,
                elements,
            });
        }

        let mut added_unions: Vec<(String, Vec<TypeId>)> = Vec::with_capacity(src_unions.len());
        for u in src_unions {
            let new_sid = remapper.union_id_map[&u.schema_id];
            let variants: Vec<TypeId> = u
                .variants
                .iter()
                .map(|&tid| remapper.remap_type_id(tid))
                .collect();
            remapper
                .registry
                .union_cache
                .entry(variants.clone())
                .or_insert(new_sid);
            added_unions.push((u.name.clone(), variants.clone()));
            remapper.registry.unions.push(IrUnionSchema {
                schema_id: new_sid,
                name: u.name.clone(),
                variants,
            });
        }

        let remapped_rpcs: Vec<IrRpcEndpoint> = src_rpcs
            .iter()
            .map(|rpc| {
                remapper.source_file.clone_from(&rpc.source_file);
                IrRpcEndpoint {
                    rpc_id: rpc.rpc_id,
                    name: rpc.name.clone(),
                    source_file: rpc.source_file.clone(),
                    source_symbol: rpc.source_symbol.clone(),
                    params: rpc
                        .params
                        .iter()
                        .map(|(pname, pty)| (pname.clone(), remapper.remap_type(*pty)))
                        .collect(),
                    ret_ty: remapper.remap_type(rpc.ret_ty),
                }
            })
            .collect();

        for (u_name, variants) in added_unions {
            if let Some((lhs, rhs)) = self.find_ambiguous_union_pair(&variants) {
                diagnostics.push(FrontendDiagnostic::file_error(
                    fallback_file.clone(),
                    "E0201",
                    format!(
                        "union `{u_name}` variants `{}` and `{}` are runtime-indistinguishable in unboxed JavaScript",
                        self.display_type(lhs),
                        self.display_type(rhs)
                    ),
                ));
            }
        }

        remapped_rpcs
    }
}
