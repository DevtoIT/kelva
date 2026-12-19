use kelvac_ir::{IrComponent, IrEnumSchema, IrStructField, IrStructSchema, IrType, IrUnionSchema};
use kelvac_rs_common::CodeWriter;

use crate::emit::RustViewEmitter;

impl RustViewEmitter<'_> {
    pub(crate) fn emit_struct_def(&self, w: &mut CodeWriter, s: &IrStructSchema) {
        let name = &self.names.struct_names[&s.schema_id];
        let fnames = &self.names.struct_fields[&s.schema_id];

        if s.fields.is_empty() {
            w.line("#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]");
            w.line_fmt(format_args!("pub struct {name} {{}}"));
            w.blank();
            return;
        }

        w.line("#[derive(Debug, Clone, PartialEq)]");
        w.block(&format!("pub struct {name}"), |w| {
            for (idx, field) in s.fields.iter().enumerate() {
                let fname = &fnames[idx];
                let boxed = self.cyclic_struct_set.contains(&(s.schema_id, idx));
                let fty = self.rust_field_type(field.ty, boxed);
                w.line_fmt(format_args!("pub {fname}: {fty},"));
            }
        });
        w.blank();
    }

    pub(crate) fn emit_enum_def(&self, w: &mut CodeWriter, e: &IrEnumSchema) {
        let name = &self.names.enum_names[&e.schema_id];
        let vnames = &self.names.enum_variants[&e.schema_id];

        w.line("#[derive(Debug, Clone, PartialEq)]");
        w.block(&format!("pub enum {name}"), |w| {
            for (v_idx, variant) in e.variants.iter().enumerate() {
                let vname = &vnames[v_idx];
                if variant.fields.is_empty() {
                    w.line_fmt(format_args!("{vname},"));
                } else {
                    let vfnames = self
                        .names
                        .enum_variant_fields(e.schema_id, v_idx)
                        .unwrap_or(&[]);
                    w.block_suffix(vname, ",", |w| {
                        for (f_idx, field) in variant.fields.iter().enumerate() {
                            let fname = &vfnames[f_idx];
                            let boxed = self.cyclic_enum_set.contains(&(e.schema_id, v_idx, f_idx));
                            let fty = self.rust_field_type(field.ty, boxed);
                            w.line_fmt(format_args!("{fname}: {fty},"));
                        }
                    });
                }
            }
        });
        w.blank();
    }

    pub(crate) fn emit_union_def(&self, w: &mut CodeWriter, u: &IrUnionSchema) {
        let name = &self.names.union_names[&u.schema_id];
        let vnames = &self.names.union_variants[&u.schema_id];

        w.line("#[derive(Debug, Clone, PartialEq)]");
        w.block(&format!("pub enum {name}"), |w| {
            for (v_idx, &tid) in u.variants.iter().enumerate() {
                let vname = &vnames[v_idx];
                let boxed = self.cyclic_union_set.contains(&(u.schema_id, v_idx));
                let vty = self
                    .ir
                    .resolve_type(tid)
                    .map_or_else(|| "()".to_owned(), |t| self.rust_field_type(t, boxed));
                w.line_fmt(format_args!("{vname}({vty}),"));
            }
        });
        w.blank();
    }

    pub(crate) fn emit_struct_encoder(&self, w: &mut CodeWriter, s: &IrStructSchema) {
        let name = &self.names.struct_names[&s.schema_id];
        let snake = &self.names.struct_snake[&s.schema_id];
        let fnames = &self.names.struct_fields[&s.schema_id];

        w.block(
            &format!(
                "pub fn encode_{snake}_kbp(kbp: &mut kelva::kbp::KbpBuilder, val: &{name}) -> u32"
            ),
            |w| {
                if s.byte_size == 0 || s.fields.is_empty() {
                    w.line("let _ = (kbp, val);");
                    w.line("0");
                    return;
                }

                w.line_fmt(format_args!(
                    "let off = kbp.reserve_struct({});",
                    s.byte_size
                ));
                for (idx, field) in s.fields.iter().enumerate() {
                    let fname = &fnames[idx];
                    let boxed = self.cyclic_struct_set.contains(&(s.schema_id, idx));
                    let access = format!("val.{fname}");
                    self.emit_static_field_write(w, "off", field, &access, boxed, false);
                }
                w.line("off");
            },
        );
        w.blank();
    }

    pub(crate) fn emit_enum_encoder(&self, w: &mut CodeWriter, e: &IrEnumSchema) {
        let name = &self.names.enum_names[&e.schema_id];
        let snake = &self.names.enum_snake[&e.schema_id];
        let vnames = &self.names.enum_variants[&e.schema_id];

        w.block(
            &format!(
                "pub fn encode_{snake}_kbp(kbp: &mut kelva::kbp::KbpBuilder, val: &{name}) -> kelva::kbp::TaggedSlot"
            ),
            |w| {
                if e.variants.is_empty() {
                    w.line("let _ = (kbp, val);");
                    w.line("kelva::kbp::TaggedSlot::null()");
                    return;
                }

                w.block("match val", |w| {
                    for (v_idx, variant) in e.variants.iter().enumerate() {
                        let vname = &vnames[v_idx];
                        if variant.fields.is_empty() {
                            w.line_fmt(format_args!(
                                "{name}::{vname} => kelva::kbp::TaggedSlot::tagged_enum_at({}, {v_idx}, 0),",
                                e.schema_id
                            ));
                        } else {
                            let vfnames = self
                                .names
                                .enum_variant_fields(e.schema_id, v_idx)
                                .unwrap_or(&[]);
                            let pat = vfnames.join(", ");
                            w.block(&format!("{name}::{vname} {{ {pat} }} =>"), |w| {
                                if variant.byte_size == 0 {
                                    w.line_fmt(format_args!(
                                        "kelva::kbp::TaggedSlot::tagged_enum_at({}, {v_idx}, 0)",
                                        e.schema_id
                                    ));
                                } else {
                                    w.line_fmt(format_args!(
                                        "let (slot, off) = kbp.reserve_tagged_enum({}, {v_idx}, {});",
                                        e.schema_id, variant.byte_size
                                    ));
                                    for (f_idx, field) in variant.fields.iter().enumerate() {
                                        let fname = &vfnames[f_idx];
                                        let boxed =
                                            self.cyclic_enum_set.contains(&(e.schema_id, v_idx, f_idx));
                                        self.emit_static_field_write(
                                            w, "off", field, fname, boxed, true,
                                        );
                                    }
                                    w.line("slot");
                                }
                            });
                        }
                    }
                });
            },
        );
        w.blank();
    }

    pub(crate) fn emit_union_encoder(&self, w: &mut CodeWriter, u: &IrUnionSchema) {
        let name = &self.names.union_names[&u.schema_id];
        let snake = &self.names.union_snake[&u.schema_id];
        let vnames = &self.names.union_variants[&u.schema_id];

        w.block(
            &format!(
                "pub fn encode_{snake}_kbp(kbp: &mut kelva::kbp::KbpBuilder, val: &{name}) -> kelva::kbp::TaggedSlot"
            ),
            |w| {
                if u.variants.is_empty() {
                    w.line("let _ = (kbp, val);");
                    w.line("kelva::kbp::TaggedSlot::null()");
                    return;
                }
                w.block("match val", |w| {
                    for (v_idx, &tid) in u.variants.iter().enumerate() {
                        let vname = &vnames[v_idx];
                        let boxed = self.cyclic_union_set.contains(&(u.schema_id, v_idx));
                        let enc = self.ir.resolve_type(tid).map_or_else(
                            || "kelva::kbp::TaggedSlot::null()".to_owned(),
                            |vty| {
                                if boxed {
                                    if let IrType::Option(inner_id) = vty {
                                        if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
                                            let inner_enc =
                                                self.encode_slot_expr("kbp", inner_ty, "__inner");
                                            format!(
                                                "match __v.as_deref() {{ Some(__inner) => {inner_enc}, None => kelva::kbp::TaggedSlot::null() }}"
                                            )
                                        } else {
                                            "kelva::kbp::TaggedSlot::null()".to_owned()
                                        }
                                    } else {
                                        self.encode_slot_expr("kbp", vty, "&**__v")
                                    }
                                } else {
                                    self.encode_slot_expr("kbp", vty, "__v")
                                }
                            },
                        );
                        w.line_fmt(format_args!("{name}::{vname}(__v) => {enc},"));
                    }
                });
            },
        );
        w.blank();
    }

    fn emit_static_field_write(
        &self,
        w: &mut CodeWriter,
        base_off: &str,
        field: &IrStructField,
        access: &str,
        boxed: bool,
        is_ref_binding: bool,
    ) {
        let off_expr = if field.byte_offset == 0 {
            base_off.to_owned()
        } else {
            format!("{base_off} + {}", field.byte_offset)
        };

        let val_copy = if is_ref_binding {
            format!("*{access}")
        } else {
            access.to_owned()
        };
        let val_ref = if is_ref_binding {
            access.to_owned()
        } else {
            format!("&{access}")
        };

        match field.ty {
            IrType::Bool => {
                w.line_fmt(format_args!(
                    "kbp.write_arena_u8({off_expr}, u8::from({val_copy}));"
                ));
            }
            IrType::I32 => {
                w.line_fmt(format_args!("kbp.write_arena_i32({off_expr}, {val_copy});"));
            }
            IrType::I64 | IrType::Timestamp => {
                w.line_fmt(format_args!("kbp.write_arena_i64({off_expr}, {val_copy});"));
            }
            IrType::F64 => {
                w.line_fmt(format_args!("kbp.write_arena_f64({off_expr}, {val_copy});"));
            }
            IrType::Struct(child_sid) => {
                if let Some(child_snake) = self.names.struct_snake.get(&child_sid) {
                    let arg = if boxed {
                        format!("&**({val_ref})")
                    } else {
                        val_ref
                    };
                    w.line_fmt(format_args!(
                        "let f_off = encode_{child_snake}_kbp(kbp, {arg});"
                    ));
                    w.line_fmt(format_args!("kbp.write_arena_u32({off_expr}, f_off);"));
                } else {
                    w.line_fmt(format_args!("kbp.write_arena_u32({off_expr}, 0);"));
                }
            }
            IrType::Option(inner_id)
                if matches!(self.ir.resolve_type(inner_id), Some(IrType::Struct(_))) =>
            {
                if let Some(IrType::Struct(child_sid)) = self.ir.resolve_type(inner_id)
                    && let Some(child_snake) = self.names.struct_snake.get(&child_sid)
                {
                    let match_expr = if boxed {
                        format!("{access}.as_deref()")
                    } else {
                        format!("{access}.as_ref()")
                    };
                    w.line_fmt(format_args!(
                        "let f_off = match {match_expr} {{ Some(inner) => encode_{child_snake}_kbp(kbp, inner), None => 0 }};"
                    ));
                    w.line_fmt(format_args!("kbp.write_arena_u32({off_expr}, f_off);"));
                } else {
                    w.line_fmt(format_args!("kbp.write_arena_u32({off_expr}, 0);"));
                }
            }
            IrType::Option(inner_id) if boxed => {
                let slot_expr = if let Some(inner_ty) = self.ir.resolve_type(inner_id) {
                    let inner_enc = self.encode_slot_expr("kbp", inner_ty, "__inner");
                    format!(
                        "match {access}.as_deref() {{ Some(__inner) => {inner_enc}, None => kelva::kbp::TaggedSlot::null() }}"
                    )
                } else {
                    "kelva::kbp::TaggedSlot::null()".to_owned()
                };
                w.line_fmt(format_args!("let f_slot = {slot_expr};"));
                w.line_fmt(format_args!("kbp.write_slot_at({off_expr}, f_slot);"));
            }
            other => {
                let effective_ref = if boxed {
                    format!("&**({val_ref})")
                } else {
                    val_ref
                };
                let slot_expr = self.encode_slot_expr("kbp", other, &effective_ref);
                w.line_fmt(format_args!("let f_slot = {slot_expr};"));
                w.line_fmt(format_args!("kbp.write_slot_at({off_expr}, f_slot);"));
            }
        }
    }

    pub(crate) fn emit_component_scope_encoder(
        &self,
        w: &mut CodeWriter,
        idx: usize,
        comp: &IrComponent,
    ) {
        let comp_snake = &self.names.comp_snake[idx];
        let props_ty = self.component_props_rust_type(comp);

        w.block(
            &format!(
                "pub fn encode_{comp_snake}_scope(kbp: &mut kelva::kbp::KbpBuilder, parent_scope_id: u32, props: &{props_ty}, signals: &[u32]) -> u32"
            ),
            |w| {
                match comp.props_type {
                    IrType::Struct(sid)
                        if self
                            .structs_by_id
                            .get(&sid)
                            .is_some_and(|s| s.byte_size > 0 && !s.fields.is_empty()) =>
                    {
                        let snake = &self.names.struct_snake[&sid];
                        w.line_fmt(format_args!(
                            "let props_off = encode_{snake}_kbp(kbp, props);"
                        ));
                    }
                    _ => {
                        w.line("let _ = props;");
                        w.line("let props_off = 0u32;");
                    }
                }
                w.line_fmt(format_args!(
                    "kbp.encode_component_scope(parent_scope_id, {}, props_off, signals)",
                    comp.schema_id
                ));
            },
        );
        w.blank();
    }
}
