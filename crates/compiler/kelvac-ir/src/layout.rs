use crate::ir::{IrStructField, IrType};

pub fn field_layout(ty: IrType, type_pool: &[IrType]) -> (u32, u32) {
    match ty {
        IrType::Unit => (0, 1),
        IrType::Bool => (1, 1),
        IrType::I32 | IrType::Struct(_) => (4, 4),
        IrType::Option(inner_id) => {
            if matches!(type_pool.get(inner_id.0 as usize), Some(IrType::Struct(_))) {
                (4, 4)
            } else {
                (8, 8)
            }
        }
        IrType::I64
        | IrType::F64
        | IrType::Timestamp
        | IrType::Utf8Str
        | IrType::TrustedHtml
        | IrType::Bytes
        | IrType::List(_)
        | IrType::Map(_, _)
        | IrType::Set(_)
        | IrType::Tuple(_)
        | IrType::Union(_)
        | IrType::TaggedEnum(_)
        | IrType::ServerHandle { .. } => (8, 8),
    }
}

pub const fn align_up(offset: u32, align: u32) -> u32 {
    if align <= 1 {
        return offset;
    }
    let rem = offset % align;
    if rem == 0 {
        offset
    } else {
        offset + (align - rem)
    }
}

pub fn layout_struct_fields(
    props: &[(String, IrType)],
    type_pool: &[IrType],
) -> (Vec<IrStructField>, u32, u32) {
    let mut fields = Vec::with_capacity(props.len());
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;

    for (name, ty) in props {
        let (size, align) = field_layout(*ty, type_pool);
        offset = align_up(offset, align);
        max_align = max_align.max(align);
        fields.push(IrStructField {
            name: name.clone(),
            ty: *ty,
            byte_offset: offset,
        });
        offset += size;
    }

    let byte_size = align_up(offset, max_align);
    (fields, byte_size, max_align)
}
