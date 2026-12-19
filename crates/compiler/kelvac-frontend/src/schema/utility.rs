use std::collections::{BTreeSet, HashMap, HashSet};

use oxc_ast::ast::{
    TSInterfaceDeclaration, TSLiteral, TSPropertySignature, TSSignature, TSType,
    TSTypeOperatorOperator,
};
use oxc_span::{GetSpan, Span};

use kelvac_ir::{IrType, layout_struct_fields};

use crate::diag::FrontendDiagnostic;
use crate::graph::ModuleId;

use super::{
    SchemaRegistry, TypeDeclRef, flatten_intersection_members, property_key_name, type_name_ident,
};

impl<'a> SchemaRegistry<'a> {
    pub(super) fn resolve_partial_or_required(
        &mut self,
        module_id: ModuleId,
        inner_ts: &'a TSType<'a>,
        make_partial: bool,
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let util_name = if make_partial { "Partial" } else { "Required" };
        let inner_ty = self.resolve_ts_type(module_id, inner_ts, None, diagnostics)?;
        let IrType::Struct(base_sid) = inner_ty else {
            self.push_error(
                module_id,
                span,
                "E0201",
                format!("`{util_name}<T>` requires an object or interface type in Kelva boundary schemas"),
                diagnostics,
            );
            return None;
        };
        let Some(base_schema) = self.get_struct(base_sid).cloned() else {
            self.push_error(
                module_id,
                span,
                "E0201",
                format!(
                    "cyclic `{util_name}<T>` reference is not supported in Kelva boundary schemas"
                ),
                diagnostics,
            );
            return None;
        };
        let slot_props = self.get_struct_slot_props(base_sid).to_vec();
        let handler_props = self.get_struct_handler_props(base_sid).to_vec();

        let transformed: Vec<(String, IrType)> = base_schema
            .fields
            .iter()
            .map(|f| {
                let ty = if make_partial {
                    if matches!(f.ty, IrType::Option(_)) {
                        f.ty
                    } else {
                        let tid = self.intern_type(f.ty);
                        IrType::Option(tid)
                    }
                } else if let IrType::Option(inner_id) = f.ty {
                    self.resolve_type_id(inner_id).unwrap_or(f.ty)
                } else {
                    f.ty
                };
                (f.name.clone(), ty)
            })
            .collect();

        let default_name = format!("{util_name}_{}", base_schema.name);
        let name = hint_name.map_or(default_name, ToOwned::to_owned);
        let built = self.build_struct_from_resolved_fields(
            module_id,
            name,
            &transformed,
            span,
            diagnostics,
        )?;
        if let IrType::Struct(new_sid) = built {
            self.set_struct_special_props(new_sid, slot_props, handler_props);
        }
        Some(built)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_pick_or_omit(
        &mut self,
        module_id: ModuleId,
        target_ts: &'a TSType<'a>,
        keys_ts: &'a TSType<'a>,
        is_pick: bool,
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let util_name = if is_pick { "Pick" } else { "Omit" };
        let target_ty = self.resolve_ts_type(module_id, target_ts, None, diagnostics)?;
        let IrType::Struct(base_sid) = target_ty else {
            self.push_error(
                module_id,
                span,
                "E0201",
                format!("`{util_name}<T, K>` requires an object or interface type for `T`"),
                diagnostics,
            );
            return None;
        };
        let Some(base_schema) = self.get_struct(base_sid).cloned() else {
            self.push_error(
                module_id,
                span,
                "E0201",
                format!(
                    "cyclic `{util_name}<T, K>` reference is not supported in Kelva boundary schemas"
                ),
                diagnostics,
            );
            return None;
        };
        let base_slots = self.get_struct_slot_props(base_sid).to_vec();
        let base_handlers = self.get_struct_handler_props(base_sid).to_vec();

        let mut keys = BTreeSet::new();
        if !self.extract_static_key_set(module_id, keys_ts, &mut keys, &mut HashSet::new()) {
            self.push_error(
                module_id,
                keys_ts.span(),
                "E0201",
                format!("`{util_name}<T, K>` requires static string literal keys for `K`"),
                diagnostics,
            );
            return None;
        }

        if is_pick {
            for k in &keys {
                if !base_schema.fields.iter().any(|f| f.name == *k)
                    && !base_slots.contains(k)
                    && !base_handlers.contains(k)
                {
                    self.push_error(
                        module_id,
                        keys_ts.span(),
                        "E0201",
                        format!("key `{k}` does not exist on `{}`", base_schema.name),
                        diagnostics,
                    );
                    return None;
                }
            }
        }

        let keep = |name: &String| {
            if is_pick {
                keys.contains(name)
            } else {
                !keys.contains(name)
            }
        };

        let filtered: Vec<(String, IrType)> = base_schema
            .fields
            .iter()
            .filter(|f| keep(&f.name))
            .map(|f| (f.name.clone(), f.ty))
            .collect();
        let slot_props: Vec<String> = base_slots.into_iter().filter(&keep).collect();
        let handler_props: Vec<String> = base_handlers.into_iter().filter(&keep).collect();

        let default_name = format!("{util_name}_{}", base_schema.name);
        let name = hint_name.map_or(default_name, ToOwned::to_owned);
        let built =
            self.build_struct_from_resolved_fields(module_id, name, &filtered, span, diagnostics)?;
        if let IrType::Struct(new_sid) = built {
            self.set_struct_special_props(new_sid, slot_props, handler_props);
        }
        Some(built)
    }

    fn extract_static_key_set(
        &mut self,
        module_id: ModuleId,
        ts_ty: &'a TSType<'a>,
        out: &mut BTreeSet<String>,
        visited: &mut HashSet<(ModuleId, String)>,
    ) -> bool {
        match ts_ty {
            TSType::TSParenthesizedType(p) => {
                self.extract_static_key_set(module_id, &p.type_annotation, out, visited)
            }
            TSType::TSLiteralType(lit) => match &lit.literal {
                TSLiteral::StringLiteral(s) => {
                    if let Some(val) = s.value.as_str() {
                        out.insert(val.to_owned());
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            },
            TSType::TSUnionType(u) => u
                .types
                .iter()
                .all(|m| self.extract_static_key_set(module_id, m, out, visited)),
            TSType::TSTypeOperatorType(op) if op.operator == TSTypeOperatorOperator::Keyof => {
                let mut tmp_diags = Vec::new();
                if let Some(IrType::Struct(sid)) =
                    self.resolve_ts_type(module_id, &op.type_annotation, None, &mut tmp_diags)
                    && let Some(schema) = self.get_struct(sid)
                {
                    for f in &schema.fields {
                        out.insert(f.name.clone());
                    }
                    return true;
                }
                false
            }
            TSType::TSTypeReference(tr) => {
                let Some(name) = type_name_ident(&tr.type_name) else {
                    return false;
                };
                let Some((target_mod, target_name, TypeDeclRef::TypeAlias(alias))) =
                    self.lookup_type_decl(module_id, name)
                else {
                    return false;
                };
                if !visited.insert((target_mod, target_name.clone())) {
                    return false;
                }
                let ok =
                    self.extract_static_key_set(target_mod, &alias.type_annotation, out, visited);
                visited.remove(&(target_mod, target_name));
                ok
            }
            _ => false,
        }
    }

    pub(super) fn resolve_intersection_type(
        &mut self,
        module_id: ModuleId,
        members: &'a [TSType<'a>],
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let mut flat_members = Vec::new();
        flatten_intersection_members(members, &mut flat_members);

        let mut merged_fields: Vec<(String, IrType)> = Vec::new();
        let mut field_index: HashMap<String, usize> = HashMap::new();
        let mut slot_props: Vec<String> = Vec::new();
        let mut handler_props: Vec<String> = Vec::new();

        for member in flat_members {
            let member_ty = self.resolve_ts_type(module_id, member, None, diagnostics)?;
            let IrType::Struct(sid) = member_ty else {
                self.push_error(
                    module_id,
                    member.span(),
                    "E0201",
                    "intersection type member must be an object or interface type in Kelva boundary schemas".to_owned(),
                    diagnostics,
                );
                return None;
            };
            let Some(schema) = self.get_struct(sid).cloned() else {
                self.push_error(
                    module_id,
                    member.span(),
                    "E0201",
                    "cyclic intersection type reference is not supported in Kelva boundary schemas"
                        .to_owned(),
                    diagnostics,
                );
                return None;
            };
            for slot in self.get_struct_slot_props(sid) {
                if !slot_props.contains(slot) {
                    slot_props.push(slot.clone());
                }
            }
            for handler in self.get_struct_handler_props(sid) {
                if !handler_props.contains(handler) {
                    handler_props.push(handler.clone());
                }
            }
            for f in schema.fields {
                if let Some(&idx) = field_index.get(&f.name) {
                    let existing_ty = merged_fields[idx].1;
                    if existing_ty == f.ty {
                        continue;
                    }
                    if let IrType::Option(inner_id) = existing_ty
                        && self.resolve_type_id(inner_id) == Some(f.ty)
                    {
                        merged_fields[idx].1 = f.ty;
                        continue;
                    }
                    if let IrType::Option(inner_id) = f.ty
                        && self.resolve_type_id(inner_id) == Some(existing_ty)
                    {
                        continue;
                    }
                    self.push_error(
                        module_id,
                        member.span(),
                        "E0201",
                        format!(
                            "conflicting types for property `{}` in intersection type",
                            f.name
                        ),
                        diagnostics,
                    );
                    return None;
                }
                field_index.insert(f.name.clone(), merged_fields.len());
                merged_fields.push((f.name, f.ty));
            }
        }

        let name = self.next_inline_name(hint_name, "InlineIntersection");
        let built = self.build_struct_from_resolved_fields(
            module_id,
            name,
            &merged_fields,
            span,
            diagnostics,
        )?;
        if let IrType::Struct(new_sid) = built {
            self.set_struct_special_props(new_sid, slot_props, handler_props);
        }
        Some(built)
    }

    pub(super) fn gather_interface_props(
        &self,
        module_id: ModuleId,
        iface: &'a TSInterfaceDeclaration<'a>,
        out: &mut Vec<(ModuleId, &'a TSPropertySignature<'a>)>,
        visited: &mut HashMap<(ModuleId, String), bool>,
    ) -> Option<()> {
        let key = (module_id, iface.id.name.as_str().to_owned());
        if let Some(&done) = visited.get(&key) {
            return done.then_some(());
        }
        visited.insert(key.clone(), false);
        for heritage in &iface.extends {
            if heritage.type_arguments.is_some() {
                return None;
            }
            let base_name = type_name_ident(&heritage.type_name)?;
            let (base_mod, _, TypeDeclRef::Interface(base_iface)) =
                self.lookup_type_decl(module_id, base_name)?
            else {
                return None;
            };
            if base_iface
                .type_parameters
                .as_ref()
                .is_some_and(|tp| !tp.params.is_empty())
            {
                return None;
            }
            self.gather_interface_props(base_mod, base_iface, out, visited)?;
        }
        for sig in &iface.body.body {
            let TSSignature::TSPropertySignature(prop) = sig else {
                return None;
            };
            let prop_name = property_key_name(&prop.key)?;
            if let Some(existing) = out
                .iter_mut()
                .find(|(_, p)| property_key_name(&p.key).as_deref() == Some(prop_name.as_str()))
            {
                *existing = (module_id, prop.as_ref());
            } else {
                out.push((module_id, prop.as_ref()));
            }
        }
        visited.insert(key, true);
        Some(())
    }

    pub(super) fn resolve_properties_to_layout(
        &mut self,
        props: &[(ModuleId, String, &'a TSPropertySignature<'a>)],
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<(Vec<kelvac_ir::IrStructField>, u32, u32)> {
        let mut resolved = Vec::with_capacity(props.len());
        for (prop_mod, name, prop) in props {
            let Some(ann) = &prop.type_annotation else {
                self.push_error(
                    *prop_mod,
                    prop.span,
                    "E0201",
                    format!("property `{name}` must have an explicit type annotation"),
                    diagnostics,
                );
                return None;
            };
            let mut ty =
                self.resolve_ts_type(*prop_mod, &ann.type_annotation, Some(name), diagnostics)?;
            if prop.optional && !matches!(ty, IrType::Option(_)) {
                let inner_id = self.intern_type(ty);
                ty = IrType::Option(inner_id);
            }
            resolved.push((name.clone(), ty));
        }
        Some(layout_struct_fields(&resolved, &self.type_pool.borrow()))
    }

    pub(super) fn collect_named_properties(
        &self,
        module_id: ModuleId,
        members: &'a [TSSignature<'a>],
        non_prop_msg: &str,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<Vec<(ModuleId, String, &'a TSPropertySignature<'a>)>> {
        let mut out = Vec::with_capacity(members.len());
        for sig in members {
            match sig {
                TSSignature::TSPropertySignature(prop) => {
                    let Some(key_name) = property_key_name(&prop.key) else {
                        self.push_error(
                            module_id,
                            prop.span,
                            "E0201",
                            "computed property keys are not supported in boundary schemas"
                                .to_owned(),
                            diagnostics,
                        );
                        return None;
                    };
                    out.push((module_id, key_name, prop.as_ref()));
                }
                other => {
                    self.push_error(
                        module_id,
                        other.span(),
                        "E0201",
                        non_prop_msg.to_owned(),
                        diagnostics,
                    );
                    return None;
                }
            }
        }
        Some(out)
    }
}
