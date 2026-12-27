use kelvac_ir::{IrEnumSchema, IrStructField, IrStructSchema, IrType, IrUnionSchema};
use kelvac_rs_common::{CodeWriter, emit_dev_json_val};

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
        emit_dev_json_val(
            w,
            self.ir,
            &self.names,
            ty,
            val_ref,
            "__handles",
            "__out",
            boxed,
            depth,
        );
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
