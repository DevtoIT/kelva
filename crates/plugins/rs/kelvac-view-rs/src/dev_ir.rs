use kelvac_ir::{IrEnumSchema, IrStructField, IrStructSchema, IrType, IrUnionSchema};
use kelvac_rs_common::CodeWriter;

use crate::emit::RustViewEmitter;

impl RustViewEmitter<'_> {
    pub(crate) fn emit_struct_dev_ir_impl(&self, w: &mut CodeWriter, s: &IrStructSchema) {
        let name = &self.names.struct_names[&s.schema_id];
        let fnames = &self.names.struct_fields[&s.schema_id];

        emit_dev_ir_impl(w, name, |w| {
            w.line_fmt(format_args!(
                "__out.push_str(\"{{\\\"Struct\\\":{{\\\"schema_id\\\":{},\\\"fields\\\":[\");",
                s.schema_id
            ));
            self.emit_dev_ir_fields(w, &s.fields, fnames, true, Some((s.schema_id, None)));
            w.line("__out.push_str(\"]}}\");");
        });
    }

    pub(crate) fn emit_enum_dev_ir_impl(&self, w: &mut CodeWriter, e: &IrEnumSchema) {
        let name = &self.names.enum_names[&e.schema_id];
        let vnames = &self.names.enum_variants[&e.schema_id];

        emit_dev_ir_impl(w, name, |w| {
            if e.variants.is_empty() {
                w.line("let _ = __handles;");
                w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                return;
            }
            w.block("match self", |w| {
                for (v_idx, variant) in e.variants.iter().enumerate() {
                    let vname = &vnames[v_idx];
                    let header = if variant.fields.is_empty() {
                        format!("Self::{vname} =>")
                    } else {
                        let vfnames = self
                            .names
                            .enum_variant_fields(e.schema_id, v_idx)
                            .unwrap_or(&[]);
                        format!("Self::{vname} {{ {} }} =>", vfnames.join(", "))
                    };
                    w.block(&header, |w| {
                        w.line_fmt(format_args!(
                            "__out.push_str(\"{{\\\"Enum\\\":{{\\\"schema_id\\\":{},\\\"variant\\\":\");",
                            e.schema_id
                        ));
                        w.line_fmt(format_args!(
                            "kelva::ssr::dev_json::write_dev_json_str(__out, {:?});",
                            variant.name
                        ));
                        if variant.fields.is_empty() {
                            w.line("__out.push_str(\",\\\"fields\\\":[]}}\");");
                        } else {
                            let vfnames = self
                                .names
                                .enum_variant_fields(e.schema_id, v_idx)
                                .unwrap_or(&[]);
                            w.line("__out.push_str(\",\\\"fields\\\":[\");");
                            self.emit_dev_ir_fields(
                                w,
                                &variant.fields,
                                vfnames,
                                false,
                                Some((e.schema_id, Some(v_idx))),
                            );
                            w.line("__out.push_str(\"]}}\");");
                        }
                    });
                }
            });
        });
    }

    pub(crate) fn emit_union_dev_ir_impl(&self, w: &mut CodeWriter, u: &IrUnionSchema) {
        let name = &self.names.union_names[&u.schema_id];
        let vnames = &self.names.union_variants[&u.schema_id];

        emit_dev_ir_impl(w, name, |w| {
            if u.variants.is_empty() {
                w.line("let _ = __handles;");
                w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                return;
            }
            w.block("match self", |w| {
                for (v_idx, &tid) in u.variants.iter().enumerate() {
                    let vname = &vnames[v_idx];
                    w.block(&format!("Self::{vname}(__v) =>"), |w| {
                        let boxed = self.cyclic_union_set.contains(&(u.schema_id, v_idx));
                        if let Some(vty) = self.ir.resolve_type(tid) {
                            self.emit_dev_ir_val(w, vty, "__v", boxed, 0);
                        } else {
                            w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                        }
                    });
                }
            });
        });
    }

    fn emit_dev_ir_fields(
        &self,
        w: &mut CodeWriter,
        fields: &[IrStructField],
        fnames: &[String],
        prefix_self: bool,
        owner: Option<(u16, Option<usize>)>,
    ) {
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                w.line("__out.push(',');");
            }
            let fname = &fnames[idx];
            let boxed = match owner {
                Some((sid, None)) => self.cyclic_struct_set.contains(&(sid, idx)),
                Some((eid, Some(v_idx))) => self.cyclic_enum_set.contains(&(eid, v_idx, idx)),
                None => false,
            };
            w.line("__out.push('[');");
            w.line_fmt(format_args!(
                "kelva::ssr::dev_json::write_dev_json_str(__out, {:?});",
                field.name
            ));
            w.line("__out.push(',');");
            let val_ref = if prefix_self {
                format!("&self.{fname}")
            } else {
                fname.clone()
            };
            self.emit_dev_ir_val(w, field.ty, &val_ref, boxed, 0);
            w.line("__out.push(']');");
        }
    }

    fn emit_dev_ir_val(
        &self,
        w: &mut CodeWriter,
        ty: IrType,
        val_ref: &str,
        boxed: bool,
        depth: usize,
    ) {
        if boxed {
            if let IrType::Option(inner_id) = ty {
                if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
                    let var = format!("__opt_{depth}");
                    w.block(&format!("match ({val_ref}).as_deref()"), |w| {
                        w.block(&format!("Some({var}) =>"), |w| {
                            self.emit_dev_ir_val(w, inner_ty, &var, false, depth + 1);
                        });
                        w.line("None => kelva::ssr::dev_json::write_dev_val_null(__out),");
                    });
                } else {
                    w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                }
                return;
            }
            let unboxed = format!("&**({val_ref})");
            self.emit_dev_ir_val(w, ty, &unboxed, false, depth);
            return;
        }

        if self.can_delegate_to_trait(ty) {
            w.line_fmt(format_args!(
                "kelva::ssr::ToDevIrJson::write_dev_ir_json_with_handles({val_ref}, __handles, __out);"
            ));
            return;
        }

        match ty {
            IrType::Timestamp => {
                w.line_fmt(format_args!(
                    "kelva::ssr::dev_json::write_dev_val_timestamp(__out, *({val_ref}));"
                ));
            }
            IrType::Bytes => {
                w.line_fmt(format_args!(
                    "kelva::ssr::dev_json::write_dev_val_bytes(__out, ({val_ref}).as_slice());"
                ));
            }
            IrType::Tuple(sid) => {
                let tup_var = format!("__tup_{depth}");
                w.line_fmt(format_args!("let {tup_var} = {val_ref};"));
                w.line("__out.push_str(\"{\\\"Tuple\\\":[\");");
                if let Some(schema) = self.ir.resolve_tuple(sid) {
                    for (idx, &elem_id) in schema.elements.iter().enumerate() {
                        if idx > 0 {
                            w.line("__out.push(',');");
                        }
                        if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                            let elem_ref = format!("&{tup_var}.{idx}");
                            self.emit_dev_ir_val(w, elem_ty, &elem_ref, false, depth + 1);
                        } else {
                            w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                        }
                    }
                }
                w.line("__out.push_str(\"]}\");");
            }
            IrType::Option(inner_id) => {
                if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
                    let var = format!("__opt_{depth}");
                    w.block(&format!("match ({val_ref}).as_ref()"), |w| {
                        w.block(&format!("Some({var}) =>"), |w| {
                            self.emit_dev_ir_val(w, inner_ty, &var, false, depth + 1);
                        });
                        w.line("None => kelva::ssr::dev_json::write_dev_val_null(__out),");
                    });
                } else {
                    w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
                }
            }
            IrType::List(elem_id) | IrType::Set(elem_id) => {
                let tag = if matches!(ty, IrType::List(_)) {
                    "List"
                } else {
                    "Set"
                };
                let idx_var = format!("__i_{depth}");
                let val_var = format!("__v_{depth}");
                w.line_fmt(format_args!("__out.push_str(\"{{\\\"{tag}\\\":[\");"));
                if let Some(elem_ty) = self.ir.resolve_type(elem_id) {
                    w.block(
                        &format!("for ({idx_var}, {val_var}) in ({val_ref}).iter().enumerate()"),
                        |w| {
                            w.line_fmt(format_args!("if {idx_var} > 0 {{ __out.push(','); }}"));
                            self.emit_dev_ir_val(w, elem_ty, &val_var, false, depth + 1);
                        },
                    );
                }
                w.line("__out.push_str(\"]}\");");
            }
            IrType::Map(k_id, v_id) => {
                let idx_var = format!("__i_{depth}");
                let key_var = format!("__k_{depth}");
                let val_var = format!("__v_{depth}");
                w.line("__out.push_str(\"{\\\"Map\\\":[\");");
                if let (Some(k_ty), Some(v_ty)) =
                    (self.ir.resolve_type(k_id), self.ir.resolve_type(v_id))
                {
                    w.block(
                        &format!(
                            "for ({idx_var}, ({key_var}, {val_var})) in ({val_ref}).iter().enumerate()"
                        ),
                        |w| {
                            w.line_fmt(format_args!("if {idx_var} > 0 {{ __out.push(','); }}"));
                            w.line("__out.push('[');");
                            self.emit_dev_ir_val(w, k_ty, &key_var, false, depth + 1);
                            w.line("__out.push(',');");
                            self.emit_dev_ir_val(w, v_ty, &val_var, false, depth + 1);
                            w.line("__out.push(']');");
                        },
                    );
                }
                w.line("__out.push_str(\"]}\");");
            }
            _ => {
                w.line("kelva::ssr::dev_json::write_dev_val_null(__out);");
            }
        }
    }

    fn can_delegate_to_trait(&self, ty: IrType) -> bool {
        match ty {
            IrType::Bool
            | IrType::I32
            | IrType::I64
            | IrType::F64
            | IrType::Utf8Str
            | IrType::TrustedHtml
            | IrType::ServerHandle { .. } => true,
            IrType::Struct(sid) => self.names.struct_names.contains_key(&sid),
            IrType::TaggedEnum(sid) => self.names.enum_names.contains_key(&sid),
            IrType::Union(sid) => self.names.union_names.contains_key(&sid),
            IrType::Option(id) | IrType::List(id) | IrType::Set(id) => self
                .ir
                .resolve_type(id)
                .is_some_and(|inner| self.can_delegate_to_trait(inner)),
            IrType::Map(k, v) => {
                self.ir
                    .resolve_type(k)
                    .is_some_and(|kt| self.can_delegate_to_trait(kt))
                    && self
                        .ir
                        .resolve_type(v)
                        .is_some_and(|vt| self.can_delegate_to_trait(vt))
            }
            IrType::Timestamp | IrType::Bytes | IrType::Tuple(_) => false,
        }
    }
}

fn emit_dev_ir_impl(w: &mut CodeWriter, name: &str, body: impl FnOnce(&mut CodeWriter)) {
    w.line("#[cfg(any(debug_assertions, feature = \"dev-json\"))]");
    w.block(&format!("impl kelva::ssr::ToDevIrJson for {name}"), |w| {
        w.block(
            "fn write_dev_ir_json_with_handles(&self, __handles: &[&[u8]], __out: &mut String)",
            body,
        );
    });
    w.blank();
}
