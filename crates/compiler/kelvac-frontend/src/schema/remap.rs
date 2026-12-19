use std::collections::{HashMap, HashSet};

use kelvac_ir::{
    IrEnumSchema, IrEnumVariant, IrRpcEndpoint, IrStructField, IrStructSchema, IrTupleSchema,
    IrType, IrUnionSchema, TypeId,
};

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
            IrType::Bool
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
            return self.registry.intern_type(IrType::Utf8Str);
        }
        let remapped = self
            .src_type_pool
            .get(old_id.0 as usize)
            .copied()
            .map_or(IrType::Utf8Str, |inner| self.remap_type(inner));
        self.visiting.remove(&old_id);
        let new_id = self.registry.intern_type(remapped);
        self.type_id_map.insert(old_id, new_id);
        new_id
    }
}

impl SchemaRegistry<'_> {
    pub(crate) fn merge_discovered(
        &mut self,
        src_type_pool: &[IrType],
        src_structs: &[IrStructSchema],
        src_enums: &[IrEnumSchema],
        src_tuples: &[IrTupleSchema],
        src_unions: &[IrUnionSchema],
        src_rpcs: &[IrRpcEndpoint],
    ) -> Vec<IrRpcEndpoint> {
        if src_rpcs.is_empty()
            && src_structs.is_empty()
            && src_enums.is_empty()
            && src_tuples.is_empty()
            && src_unions.is_empty()
        {
            return Vec::new();
        }

        let needed = src_structs
            .len()
            .saturating_add(src_enums.len())
            .saturating_add(src_tuples.len())
            .saturating_add(src_unions.len());
        assert!(
            needed <= self.remaining_schema_ids(),
            "schema ID limit exceeded while merging discovered schemas (maximum 65,534 boundary schemas per build)"
        );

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
            remapper.registry.unions.push(IrUnionSchema {
                schema_id: new_sid,
                name: u.name.clone(),
                variants,
            });
        }

        src_rpcs
            .iter()
            .map(|rpc| IrRpcEndpoint {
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
            })
            .collect()
    }
}
