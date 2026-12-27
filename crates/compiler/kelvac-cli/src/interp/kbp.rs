use kelva_kbp::{HandleMode, KbpBuilder, TaggedSlot};
use kelvac_ir::{AttrBindKind, IrStructField, IrType, SsrIrModule};

use super::IrValue;

pub(super) fn encode_value(
    kbp: &mut KbpBuilder,
    module: &SsrIrModule,
    ty: Option<IrType>,
    val: &IrValue,
) -> TaggedSlot {
    match val {
        IrValue::Null => TaggedSlot::null(),
        IrValue::Bool(b) => TaggedSlot::bool(*b),
        IrValue::I32(v) => TaggedSlot::i32(*v),
        IrValue::I64(v) => kbp.encode_i64(*v),
        IrValue::F64(v) => kbp.encode_f64(*v),
        IrValue::Str(s) => kbp.encode_str(s),
        IrValue::Bytes(b) => kbp.encode_bytes(b),
        IrValue::Timestamp(ms) => kbp.encode_timestamp(*ms),
        IrValue::Handle { stateless, bytes } => {
            let mode = if *stateless {
                HandleMode::Stateless
            } else {
                HandleMode::Vault
            };
            kbp.push_handle(mode, bytes)
        }
        IrValue::List(items) => {
            let elem_ty = match ty {
                Some(IrType::List(id)) => module.resolve_type(id),
                _ => None,
            };
            let slots: Vec<TaggedSlot> = items
                .iter()
                .map(|item| encode_value(kbp, module, elem_ty, item))
                .collect();
            kbp.encode_array(&slots)
        }
        IrValue::Map(entries) => {
            let (k_ty, v_ty) = match ty {
                Some(IrType::Map(k, v)) => (module.resolve_type(k), module.resolve_type(v)),
                _ => (None, None),
            };
            let pairs: Vec<(TaggedSlot, TaggedSlot)> = entries
                .iter()
                .map(|(k, v)| {
                    (
                        encode_value(kbp, module, k_ty, k),
                        encode_value(kbp, module, v_ty, v),
                    )
                })
                .collect();
            kbp.encode_map(&pairs)
        }
        IrValue::Set(items) => {
            let elem_ty = match ty {
                Some(IrType::Set(id)) => module.resolve_type(id),
                _ => None,
            };
            let slots: Vec<TaggedSlot> = items
                .iter()
                .map(|item| encode_value(kbp, module, elem_ty, item))
                .collect();
            kbp.encode_set(&slots)
        }
        IrValue::Tuple(items) => {
            let elem_types = match ty {
                Some(IrType::Tuple(sid)) => {
                    module.resolve_tuple(sid).map(|t| t.elements.as_slice())
                }
                _ => None,
            };
            let slots: Vec<TaggedSlot> = items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let elem_ty = elem_types
                        .and_then(|elems| elems.get(idx))
                        .and_then(|&tid| module.resolve_type(tid));
                    encode_value(kbp, module, elem_ty, item)
                })
                .collect();
            kbp.encode_tuple(&slots)
        }
        IrValue::Struct { schema_id, fields } => {
            let off = encode_struct_value(kbp, module, *schema_id, fields);
            TaggedSlot::struct_at(*schema_id, off)
        }
        IrValue::Enum {
            schema_id,
            variant,
            fields,
        } => {
            let Some(schema) = module.resolve_enum(*schema_id) else {
                return TaggedSlot::null();
            };
            let Some((v_idx, v_schema)) = schema
                .variants
                .iter()
                .enumerate()
                .find(|(_, v)| v.name == *variant || v.tag_value == *variant)
            else {
                return TaggedSlot::null();
            };
            if v_schema.byte_size == 0 || v_schema.fields.is_empty() {
                return TaggedSlot::tagged_enum_at(*schema_id, v_idx as u8, 0);
            }
            let (slot, off) =
                kbp.reserve_tagged_enum(*schema_id, v_idx as u8, v_schema.byte_size as usize);
            write_struct_fields(
                kbp,
                module,
                off,
                v_schema.byte_size,
                &v_schema.fields,
                fields,
            );
            slot
        }
    }
}

pub(super) fn encode_struct_value(
    kbp: &mut KbpBuilder,
    module: &SsrIrModule,
    schema_id: u16,
    fields: &[(String, IrValue)],
) -> u32 {
    let Some(schema) = module.resolve_struct(schema_id) else {
        return 0;
    };
    if schema.byte_size == 0 || schema.fields.is_empty() {
        return 0;
    }
    let off = kbp.reserve_struct(schema.byte_size as usize);
    write_struct_fields(kbp, module, off, schema.byte_size, &schema.fields, fields);
    off
}

pub(super) fn bind_dom_attr(
    kbp: &mut KbpBuilder,
    sig_id: u32,
    node_id: u32,
    name: &str,
    kind: AttrBindKind,
) {
    match kind {
        AttrBindKind::Attr => kbp.bind_dom_attr(sig_id, node_id, name),
        AttrBindKind::BoolAttr => kbp.bind_dom_bool_attr(sig_id, node_id, name),
        AttrBindKind::ClassToggle => kbp.bind_dom_class_toggle(sig_id, node_id, name),
        AttrBindKind::StyleProp => kbp.bind_dom_style_prop(sig_id, node_id, name),
    }
}

fn write_struct_fields(
    kbp: &mut KbpBuilder,
    module: &SsrIrModule,
    base_off: u32,
    struct_byte_size: u32,
    schema_fields: &[IrStructField],
    values: &[(String, IrValue)],
) {
    for field in schema_fields {
        let Some(rel_end) = field.byte_offset.checked_add(match field.ty {
            IrType::Unit => 0,
            IrType::Bool => 1,
            IrType::I32 | IrType::Struct(_) => 4,
            IrType::Option(inner_id)
                if matches!(module.resolve_type(inner_id), Some(IrType::Struct(_))) =>
            {
                4
            }
            _ => 8,
        }) else {
            continue;
        };
        if rel_end > struct_byte_size {
            continue;
        }
        let Some(pos) = base_off.checked_add(field.byte_offset) else {
            continue;
        };
        let val = values
            .iter()
            .find(|(k, _)| k == &field.name)
            .map_or(&IrValue::Null, |(_, v)| v);
        match field.ty {
            IrType::Unit => {}
            IrType::Bool => {
                kbp.write_arena_u8(pos, u8::from(matches!(val, IrValue::Bool(true))));
            }
            IrType::I32 => {
                let n = match val {
                    IrValue::I32(v) => *v,
                    IrValue::I64(v) => *v as i32,
                    IrValue::F64(v) => *v as i32,
                    _ => 0,
                };
                kbp.write_arena_i32(pos, n);
            }
            IrType::I64 | IrType::Timestamp => {
                let n = match val {
                    IrValue::I64(v) | IrValue::Timestamp(v) => *v,
                    IrValue::I32(v) => i64::from(*v),
                    IrValue::F64(v) => *v as i64,
                    _ => 0,
                };
                kbp.write_arena_i64(pos, n);
            }
            IrType::F64 => {
                let n = match val {
                    IrValue::F64(v) => *v,
                    IrValue::I32(v) => f64::from(*v),
                    IrValue::I64(v) => *v as f64,
                    _ => 0.0,
                };
                kbp.write_arena_f64(pos, n);
            }
            IrType::Struct(sid) => {
                let ref_off = match val {
                    IrValue::Struct { schema_id, fields } => {
                        encode_struct_value(kbp, module, *schema_id, fields)
                    }
                    _ => encode_struct_value(kbp, module, sid, &[]),
                };
                kbp.write_arena_u32(pos, ref_off);
            }
            IrType::Option(inner_id)
                if matches!(module.resolve_type(inner_id), Some(IrType::Struct(_))) =>
            {
                let ref_off = match val {
                    IrValue::Struct { schema_id, fields } => {
                        encode_struct_value(kbp, module, *schema_id, fields)
                    }
                    _ => 0,
                };
                kbp.write_arena_u32(pos, ref_off);
            }
            other => {
                let slot = encode_value(kbp, module, Some(other), val);
                kbp.write_slot_at(pos, slot);
            }
        }
    }
}
