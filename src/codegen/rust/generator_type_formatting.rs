//! Rust type string emission (`type_to_rust`), Copy detection, and formatted generic parameters.

use crate::codegen::rust::generator::CodeGenerator;
use crate::parser::Type;

impl<'ast> CodeGenerator<'ast> {
    pub(crate) fn type_to_rust(&self, type_: &Type) -> String {
        // When the user has import aliases (e.g., `use std::collections::HashMap as Map`),
        // skip stdlib type mappings for those alias names so the alias is preserved in output.
        let aliases = &self.import_aliases;
        let map = &self.extern_submodule_qualifiers;
        if map.is_empty() && aliases.is_empty() {
            return crate::codegen::rust::types::type_to_rust(type_);
        }
        let qualify = move |s: &str| {
            let dotted = s.replace('.', "::");
            if !map.is_empty() {
                crate::codegen::rust::codegen_helpers::qualify_parent_child_external_path(
                    map, &dotted,
                )
            } else {
                dotted
            }
        };
        if aliases.is_empty() {
            crate::codegen::rust::types::type_to_rust_mapped(type_, &qualify)
        } else {
            crate::codegen::rust::types::type_to_rust_mapped_with_aliases(type_, &qualify, aliases)
        }
    }

    /// Whether a type represents a Copy value when moved out from behind a reference.
    pub(crate) fn is_copy_move_out_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => self.is_type_copy(inner),
            other => self.is_type_copy(other),
        }
    }

    /// Check if a type implements Copy.
    ///
    /// Handles:
    /// 1. Primitives (via type_analysis::is_copy_type)
    /// 2. Option<T> when T is Copy (Option<f32>, Option<AABB>, etc.)
    /// 3. User structs with @derive(Copy) (copy_types_registry)
    /// 4. Structs with all-Copy fields (struct_field_types recursive check)
    /// 5. Known game engine types from external crates (Vec3, AABB, etc.)
    pub(super) fn is_type_copy(&self, ty: &Type) -> bool {
        if let Type::Custom(name) = ty {
            let base = name.rsplit("::").next().unwrap_or(name.as_str());
            if self.non_copy_types_registry.contains(name.as_str())
                || self.non_copy_types_registry.contains(base)
                || self.signature_registry.runtime_type_is_non_copy(name)
                // Stdlib baseline: `pub use serde_json::Value` is non-Copy even when a
                // layered registry / empty WJ stub has not merged that fact (P3.669).
                || crate::analyzer::SignatureRegistry::stdlib().runtime_type_is_non_copy(name)
                || crate::analyzer::SignatureRegistry::stdlib().runtime_type_is_non_copy(base)
            {
                return false;
            }
        }
        if crate::codegen::rust::type_analysis::is_copy_type(ty) {
            return true;
        }
        match ty {
            Type::Option(inner) => self.is_type_copy(inner),
            // `[T; N]` is Copy iff `T` is (Rust). Primitive arrays hit
            // `type_analysis::is_copy_type` first; registry Copy structs need this arm.
            Type::Array(inner, _) => self.is_type_copy(inner),
            Type::Custom(name) => {
                // `WeatherType::Clear` is a variant path — Copy lives on the enum.
                let enum_name =
                    if crate::type_classification::is_enum_variant_constructor_path(name) {
                        name.rsplit_once("::")
                            .map(|(e, _)| e)
                            .unwrap_or(name.as_str())
                    } else {
                        name.as_str()
                    };
                let base = enum_name.rsplit("::").next().unwrap_or(enum_name);
                if self.copy_types_registry.contains(name.as_str())
                    || self.copy_types_registry.contains(enum_name)
                    || self.copy_types_registry.contains(base)
                {
                    return true;
                }
                // unit-only enums are Copy even when analyzer `copy_structs`
                // was empty (single-file) or registry lag before pre-pass insert.
                if self.enum_is_unit_copy(name) || self.enum_is_unit_copy(enum_name) {
                    return true;
                }
                // Fall back: all-Copy fields of a known struct (Mat4 before
                // registry convergence, or mid-impl emission order).
                if let Some(fields) = self
                    .lookup_struct_field_types(name)
                    .or_else(|| self.lookup_struct_field_types(enum_name))
                    .or_else(|| self.lookup_struct_field_types(base))
                {
                    if !fields.is_empty()
                        && fields
                            .values()
                            .all(|ft| self.is_copy_type_with_registry(ft))
                    {
                        return true;
                    }
                }
                crate::codegen::rust::type_analysis::is_known_copy_type(name.as_str())
                    || crate::codegen::rust::type_analysis::is_known_copy_type(enum_name)
                    || crate::codegen::rust::type_analysis::is_known_copy_type(base)
            }
            _ => false,
        }
    }

    /// When a match/if-let binding has type `&T`, decide `*binding` vs `.clone()` from `T`.
    /// `&T` is Copy in Rust, but `*binding` is only valid when `T: Copy`.
    pub(super) fn is_copy_pointee(&self, ty: &Type) -> bool {
        let pointee = match ty {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        self.is_type_copy(pointee)
    }

    /// `<T: Bound, U>` or the empty string.
    pub(crate) fn angle_type_params(&self, type_params: &[crate::parser::TypeParam]) -> String {
        if type_params.is_empty() {
            String::new()
        } else {
            format!("<{}>", self.format_type_params(type_params))
        }
    }

    /// `pub type Name<T: Bound> = Target;` (generic aliases keep their parameters).
    pub(crate) fn generate_type_alias(
        &self,
        name: &str,
        type_params: &[crate::parser::TypeParam],
        target: &crate::parser::Type,
        is_pub: bool,
    ) -> String {
        let pub_prefix = if is_pub { "pub " } else { "" };
        let generics = self.angle_type_params(type_params);
        format!(
            "{}type {}{} = {};\n",
            pub_prefix,
            name,
            generics,
            self.type_to_rust(target)
        )
    }

    /// A trait bound with type arguments is stored in Windjammer spelling (`Into<string>`); its
    /// arguments are types and must be mapped like any other type (`Into<String>`).
    pub(crate) fn bound_to_rust(&self, bound: &str) -> String {
        if !bound.contains('<') {
            return bound.to_string();
        }
        if let Some(open) = bound.find('<') {
            // Associated-type bindings (`Add<Output = T>`) are not types: map each side separately.
            if let Some(inner) = bound[open + 1..].strip_suffix('>') {
                if Self::split_top_level_commas(inner).iter().any(|a| a.contains(" = ")) {
                    let args: Vec<String> = Self::split_top_level_commas(inner)
                        .iter()
                        .map(|a| match a.split_once(" = ") {
                            Some((name, ty)) => format!("{} = {}", name, self.bound_to_rust(ty)),
                            None => self.bound_to_rust(a),
                        })
                        .collect();
                    return format!("{}<{}>", &bound[..open], args.join(", "));
                }
            }
        }
        let tokens = crate::lexer::Lexer::new(bound).tokenize_with_locations();
        match crate::parser::Parser::new(tokens).parse_type() {
            Ok(ty) => self.type_to_rust(&ty),
            Err(_) => bound.to_string(),
        }
    }

    fn split_top_level_commas(s: &str) -> Vec<String> {
        let (mut depth, mut cur, mut out) = (0i32, String::new(), Vec::new());
        for c in s.chars() {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(cur.trim().to_string());
                    cur.clear();
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        out.push(cur.trim().to_string());
        out
    }

    // Example: [TypeParam { name: "T", bounds: ["Display", "Clone"] }] -> "T: Display + Clone"
    pub(crate) fn format_type_params(&self, type_params: &[crate::parser::TypeParam]) -> String {
        type_params
            .iter()
            .map(|param| {
                if param.bounds.is_empty() {
                    param.name.clone()
                } else {
                    // Expand bound aliases
                    let expanded_bounds: Vec<String> = param
                        .bounds
                        .iter()
                        .flat_map(|bound| {
                            // Check if this bound is an alias
                            if let Some(traits) = self.bound_aliases.get(bound) {
                                traits.clone()
                            } else {
                                vec![self.bound_to_rust(bound)]
                            }
                        })
                        .collect();
                    format!("{}: {}", param.name, expanded_bounds.join(" + "))
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}
