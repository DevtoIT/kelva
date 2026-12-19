use std::collections::{HashMap, HashSet};

use oxc_ast::ast::{TSPropertySignature, TSSignature, TSType};
use oxc_span::Span;

use kelvac_ir::{IrEnumSchema, IrEnumVariant, IrType, IrUnionSchema, TypeId};

use crate::diag::FrontendDiagnostic;
use crate::graph::ModuleId;

use super::{
    SchemaRegistry, TryResolve, TypeDeclRef, extract_string_literal_type, pascal_case,
    property_key_name, type_name_ident,
};

impl<'a> SchemaRegistry<'a> {
    pub(super) fn intern_union(
        &mut self,
        module_id: ModuleId,
        variants: Vec<TypeId>,
        hint_name: Option<&str>,
        span: Span,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        if let Some(&schema_id) = self.union_cache.get(&variants) {
            return Some(IrType::Union(schema_id));
        }
        let schema_id = self.try_alloc_schema_id(module_id, span, diagnostics)?;
        let name = self.next_inline_name(hint_name, "InlineUnion");
        self.union_cache.insert(variants.clone(), schema_id);
        self.unions.push(IrUnionSchema {
            schema_id,
            name,
            variants,
        });
        Some(IrType::Union(schema_id))
    }

    pub(super) fn resolve_union_type(
        &mut self,
        module_id: ModuleId,
        members: &'a [TSType<'a>],
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> Option<IrType> {
        let mut has_nullish = false;
        let mut non_nullish: Vec<&'a TSType<'a>> = Vec::new();
        for member in members {
            match member {
                TSType::TSNullKeyword(_) | TSType::TSUndefinedKeyword(_) => {
                    has_nullish = true;
                }
                _ => non_nullish.push(member),
            }
        }

        if non_nullish.is_empty() {
            self.push_error(
                module_id,
                span,
                "E0201",
                "union containing only `null`/`undefined` is not supported in boundary schemas"
                    .to_owned(),
                diagnostics,
            );
            return None;
        }

        if non_nullish.len() == 1 {
            let inner = self.resolve_ts_type(module_id, non_nullish[0], hint_name, diagnostics)?;
            if has_nullish {
                if matches!(inner, IrType::Option(_)) {
                    return Some(inner);
                }
                let id = self.intern_type(inner);
                return Some(IrType::Option(id));
            }
            return Some(inner);
        }

        if non_nullish
            .iter()
            .all(|t| extract_string_literal_type(t).is_some())
        {
            let base = IrType::Utf8Str;
            if has_nullish {
                let id = self.intern_type(base);
                return Some(IrType::Option(id));
            }
            return Some(base);
        }

        match self.try_resolve_discriminated_union(
            module_id,
            &non_nullish,
            span,
            hint_name,
            diagnostics,
        ) {
            TryResolve::Resolved(enum_ty) => {
                return if has_nullish {
                    let id = self.intern_type(enum_ty);
                    Some(IrType::Option(id))
                } else {
                    Some(enum_ty)
                };
            }
            TryResolve::Failed => return None,
            TryResolve::NotApplicable => {}
        }

        let mut variant_ids: Vec<TypeId> = Vec::with_capacity(non_nullish.len());
        let mut seen: HashSet<TypeId> = HashSet::with_capacity(non_nullish.len());
        for member in non_nullish {
            let resolved = self.resolve_ts_type(module_id, member, None, diagnostics)?;
            self.push_union_variant(resolved, &mut has_nullish, &mut variant_ids, &mut seen);
        }

        if variant_ids.is_empty() {
            self.push_error(
                module_id,
                span,
                "E0201",
                "union containing only `null`/`undefined` is not supported in boundary schemas"
                    .to_owned(),
                diagnostics,
            );
            return None;
        }

        let base = if variant_ids.len() == 1 {
            self.resolve_type_id(variant_ids[0])?
        } else {
            self.intern_union(module_id, variant_ids, hint_name, span, diagnostics)?
        };

        if has_nullish {
            if matches!(base, IrType::Option(_)) {
                Some(base)
            } else {
                let id = self.intern_type(base);
                Some(IrType::Option(id))
            }
        } else {
            Some(base)
        }
    }

    fn push_union_variant(
        &mut self,
        ty: IrType,
        has_nullish: &mut bool,
        out: &mut Vec<TypeId>,
        seen: &mut HashSet<TypeId>,
    ) {
        match ty {
            IrType::Option(inner_id) => {
                *has_nullish = true;
                if let Some(inner) = self.resolve_type_id(inner_id) {
                    self.push_union_variant(inner, has_nullish, out, seen);
                }
            }
            IrType::Union(sid) => {
                let variants = self
                    .unions
                    .iter()
                    .find(|u| u.schema_id == sid)
                    .map_or_default(|u| u.variants.clone());
                for vid in variants {
                    if let Some(vty) = self.resolve_type_id(vid) {
                        self.push_union_variant(vty, has_nullish, out, seen);
                    }
                }
            }
            other => {
                let tid = self.intern_type(other);
                if seen.insert(tid) {
                    out.push(tid);
                }
            }
        }
    }

    fn try_resolve_discriminated_union(
        &mut self,
        module_id: ModuleId,
        members: &[&'a TSType<'a>],
        span: Span,
        hint_name: Option<&str>,
        diagnostics: &mut Vec<FrontendDiagnostic>,
    ) -> TryResolve {
        let mut variant_props: Vec<(String, Vec<(ModuleId, &'a TSPropertySignature<'a>)>)> =
            Vec::with_capacity(members.len());

        for member in members {
            let Some((v_name, props)) =
                self.collect_variant_properties(module_id, member, &mut HashSet::new())
            else {
                return TryResolve::NotApplicable;
            };
            variant_props.push((v_name, props));
        }

        let Some(tag_field) = find_discriminant_tag(&variant_props) else {
            return TryResolve::NotApplicable;
        };
        let enum_name = self.next_inline_name(hint_name, "InlineEnum");

        let Some(schema_id) = self.try_alloc_schema_id(module_id, span, diagnostics) else {
            return TryResolve::Failed;
        };
        let mut variants = Vec::with_capacity(variant_props.len());

        for (v_name, props) in variant_props {
            let mut tag_value = String::new();
            let mut payload_props = Vec::new();
            for (prop_mod, prop) in props {
                let Some(key_name) = property_key_name(&prop.key) else {
                    continue;
                };
                if key_name == tag_field {
                    if let Some(ann) = &prop.type_annotation
                        && let Some(lit) = extract_string_literal_type(&ann.type_annotation)
                    {
                        lit.clone_into(&mut tag_value);
                    }
                } else {
                    payload_props.push((prop_mod, key_name, prop));
                }
            }

            let variant_name = if v_name.is_empty() {
                pascal_case(&tag_value, "Variant")
            } else {
                v_name
            };

            let Some((fields, byte_size, align)) =
                self.resolve_properties_to_layout(&payload_props, diagnostics)
            else {
                return TryResolve::Failed;
            };

            variants.push(IrEnumVariant {
                name: variant_name,
                tag_value,
                byte_size,
                align,
                fields,
            });
        }

        self.enums.push(IrEnumSchema {
            schema_id,
            name: enum_name,
            tag_field,
            variants,
        });

        TryResolve::Resolved(IrType::TaggedEnum(schema_id))
    }

    fn collect_variant_properties(
        &self,
        module_id: ModuleId,
        ts_ty: &'a TSType<'a>,
        visited: &mut HashSet<(ModuleId, String)>,
    ) -> Option<(String, Vec<(ModuleId, &'a TSPropertySignature<'a>)>)> {
        match ts_ty {
            TSType::TSParenthesizedType(p) => {
                self.collect_variant_properties(module_id, &p.type_annotation, visited)
            }
            TSType::TSTypeLiteral(lit) => {
                let mut props = Vec::new();
                for sig in &lit.members {
                    let TSSignature::TSPropertySignature(prop) = sig else {
                        return None;
                    };
                    props.push((module_id, prop.as_ref()));
                }
                Some((String::new(), props))
            }
            TSType::TSTypeReference(tr) => {
                if tr.type_arguments.is_some() {
                    return None;
                }
                let name = type_name_ident(&tr.type_name)?;
                let (target_mod, target_name, decl) = self.lookup_type_decl(module_id, name)?;
                if !visited.insert((target_mod, target_name.clone())) {
                    return None;
                }
                let result = match decl {
                    TypeDeclRef::Interface(iface) => {
                        if iface
                            .type_parameters
                            .as_ref()
                            .is_some_and(|tp| !tp.params.is_empty())
                        {
                            None
                        } else {
                            let mut props = Vec::new();
                            self.gather_interface_props(
                                target_mod,
                                iface,
                                &mut props,
                                &mut HashMap::new(),
                            )
                            .map(|()| (target_name.clone(), props))
                        }
                    }
                    TypeDeclRef::TypeAlias(alias) => {
                        if alias
                            .type_parameters
                            .as_ref()
                            .is_some_and(|tp| !tp.params.is_empty())
                        {
                            None
                        } else {
                            self.collect_variant_properties(
                                target_mod,
                                &alias.type_annotation,
                                visited,
                            )
                            .map(|(_, props)| (target_name.clone(), props))
                        }
                    }
                    TypeDeclRef::Class | TypeDeclRef::Enum(_) => None,
                };
                visited.remove(&(target_mod, target_name));
                result
            }
            _ => None,
        }
    }
}

fn find_discriminant_tag(
    variants: &[(String, Vec<(ModuleId, &TSPropertySignature<'_>)>)],
) -> Option<String> {
    let (_, first_props) = variants.first()?;

    for &(_, prop) in first_props {
        let Some(candidate) = property_key_name(&prop.key) else {
            continue;
        };
        if prop.optional {
            continue;
        }
        let Some(first_val) = prop
            .type_annotation
            .as_ref()
            .and_then(|a| extract_string_literal_type(&a.type_annotation))
        else {
            continue;
        };

        let mut tag_values = HashSet::new();
        tag_values.insert(first_val);
        let mut valid_all = true;

        for (_, other_props) in &variants[1..] {
            let found = other_props.iter().find(|&&(_, p)| {
                !p.optional && property_key_name(&p.key).as_deref() == Some(candidate.as_str())
            });
            let Some(other_val) = found
                .and_then(|&(_, p)| p.type_annotation.as_ref())
                .and_then(|a| extract_string_literal_type(&a.type_annotation))
            else {
                valid_all = false;
                break;
            };
            if !tag_values.insert(other_val) {
                valid_all = false;
                break;
            }
        }

        if valid_all {
            return Some(candidate);
        }
    }

    None
}
