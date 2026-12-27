use kelvac_ir::IrType;

use super::SchemaRegistry;

impl SchemaRegistry<'_> {
    pub(crate) fn display_type(&self, ty: IrType) -> String {
        match ty {
            IrType::Unit => "void".to_owned(),
            IrType::Bool => "boolean".to_owned(),
            IrType::I32 => "i32".to_owned(),
            IrType::I64 => "i64".to_owned(),
            IrType::F64 => "number".to_owned(),
            IrType::Utf8Str => "string".to_owned(),
            IrType::TrustedHtml => "TrustedHtml".to_owned(),
            IrType::Bytes => "Uint8Array".to_owned(),
            IrType::Timestamp => "Date".to_owned(),
            IrType::Option(id) => {
                let inner = self
                    .resolve_type_id(id)
                    .map_or_else(|| "unknown".to_owned(), |t| self.display_type(t));
                format!("{inner} | null")
            }
            IrType::List(id) => {
                let inner_ty = self.resolve_type_id(id);
                let inner = inner_ty.map_or_else(|| "unknown".to_owned(), |t| self.display_type(t));
                if matches!(inner_ty, Some(IrType::Option(_) | IrType::Union(_))) {
                    format!("({inner})[]")
                } else {
                    format!("{inner}[]")
                }
            }
            IrType::Map(k, v) => {
                let ks = self
                    .resolve_type_id(k)
                    .map_or_else(|| "unknown".to_owned(), |t| self.display_type(t));
                let vs = self
                    .resolve_type_id(v)
                    .map_or_else(|| "unknown".to_owned(), |t| self.display_type(t));
                format!("Record<{ks}, {vs}>")
            }
            IrType::Set(id) => {
                let inner = self
                    .resolve_type_id(id)
                    .map_or_else(|| "unknown".to_owned(), |t| self.display_type(t));
                format!("Set<{inner}>")
            }
            IrType::Tuple(sid) => {
                let Some(t) = self.get_tuple(sid) else {
                    return "[]".to_owned();
                };
                let parts: Vec<String> = t
                    .elements
                    .iter()
                    .map(|&id| {
                        self.resolve_type_id(id)
                            .map_or_else(|| "unknown".to_owned(), |et| self.display_type(et))
                    })
                    .collect();
                format!("[{}]", parts.join(", "))
            }
            IrType::Union(sid) => {
                let Some(u) = self.unions.iter().find(|u| u.schema_id == sid) else {
                    return "unknown".to_owned();
                };
                let parts: Vec<String> = u
                    .variants
                    .iter()
                    .map(|&id| {
                        self.resolve_type_id(id)
                            .map_or_else(|| "unknown".to_owned(), |vt| self.display_type(vt))
                    })
                    .collect();
                parts.join(" | ")
            }
            IrType::Struct(sid) => self
                .get_struct(sid)
                .map_or_else(|| format!("Struct#{sid}"), |s| s.name.clone()),
            IrType::TaggedEnum(sid) => self
                .enums
                .iter()
                .find(|e| e.schema_id == sid)
                .map_or_else(|| format!("Enum#{sid}"), |e| e.name.clone()),
            IrType::ServerHandle { schema_id, .. } => self.handle_tags.get(&schema_id).map_or_else(
                || "ServerHandle".to_owned(),
                |tag| format!("ServerHandle<\"{tag}\">"),
            ),
        }
    }
}
