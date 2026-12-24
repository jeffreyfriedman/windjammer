//! Item Generation Module
//!
//! Handles generation of top-level items: structs, enums, traits, and impl blocks.
//! This includes both type declarations and their implementations.

use crate::analyzer::*;
use crate::parser::ast::DerivableTrait;
use crate::parser::OwnershipHint;
use crate::parser::*;

use std::collections::HashSet;

use super::codegen_helpers;
use super::self_analysis;
use super::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    /// E0053 / E0599: pick the `AnalyzedFunction` for this exact `impl` method AST node.
    ///
    /// `impl Trait for T` and `impl T` can both define `set_lighting` (etc.). Matching only
    /// `name` + `parent_type` + `impl_trait` can still bind the wrong analysis when trait
    /// metadata is missing cross-file; parameter names + arity are stable identifiers for the
    /// syntactic method being codegen'd.
    pub(super) fn analyzed_matches_impl_ast(
        af: &AnalyzedFunction<'ast>,
        func: &FunctionDecl<'ast>,
        impl_trait: &Option<String>,
    ) -> bool {
        if af.decl.name != func.name {
            return false;
        }
        if !func.body.is_empty() {
            // Identity, not name (C3): `a::Counter::new` vs `b::Counter::new`.
            return af.is_analysis_of(func) && af.decl.impl_trait == *impl_trait;
        }
        if af.decl.parent_type != func.parent_type {
            return false;
        }
        if af.decl.impl_trait != *impl_trait {
            return false;
        }
        if af.decl.parameters.len() != func.parameters.len() {
            return false;
        }
        af.decl
            .parameters
            .iter()
            .zip(func.parameters.iter())
            .all(|(a, b)| a.name == b.name)
    }

    pub(super) fn generate_struct(&mut self, s: &StructDecl) -> String {
        let mut output = String::new();
        let mut derives_deserialize = false;

        // Track which fields have type usize (for auto-casting in comparisons)
        let mut usize_fields = std::collections::HashSet::new();
        for field in &s.fields {
            if matches!(field.field_type, Type::Custom(ref name) if name == "usize") {
                usize_fields.insert(field.name.clone());
            }
        }
        self.usize_struct_fields
            .insert(s.name.clone(), usize_fields);

        // STRUCT FIELD TYPE TRACKING: Record all field types for type inference.
        // Preserve / re-apply Box on recursive SCCs so emit stays finite-size.
        let mut field_types = std::collections::HashMap::new();
        for field in &s.fields {
            let ty = self
                .struct_field_types
                .get(&s.name)
                .and_then(|m| m.get(&field.name))
                .filter(|t| crate::codegen::rust::recursive_struct_layout::type_is_box(t))
                .cloned()
                .unwrap_or_else(|| field.field_type.clone());
            field_types.insert(field.name.clone(), ty);
        }
        self.struct_field_types.insert(s.name.clone(), field_types);
        self.note_declared_struct(&s.name, !s.type_params.is_empty());
        crate::codegen::rust::recursive_struct_layout::apply_recursive_struct_boxing(
            &mut self.struct_field_types,
        );

        // Convert decorators to Rust attributes
        let decorator_reg = crate::decorator_registry::DecoratorRegistry::new();
        for decorator in &s.decorators {
            if decorator_reg.should_skip_for_backend(&decorator.name, self.target) {
                continue;
            }
            // `@json(...)` is Windjammer's surface; its Rust form is chosen below (ADR-0027).
            if decorator.is(DecoratorKind::Json) {
                continue;
            }

            if decorator.is(DecoratorKind::Command) {
                // Special handling for @command decorator - generates clap attributes
                // @command(name: "app", about: "Description") -> #[derive(Parser)] + #[command(...)]
                output.push_str("#[derive(Parser)]\n");

                if !decorator.arguments.is_empty() {
                    output.push_str("#[command(");
                    let args: Vec<String> = decorator
                        .arguments
                        .iter()
                        .map(|(key, expr)| {
                            format!("{} = {}", key, self.generate_expression_immut(expr))
                        })
                        .collect();
                    output.push_str(&args.join(", "));
                    output.push_str(")]\n");
                }
                continue;
            } else if decorator.is(DecoratorKind::Auto) {
                // Special handling for @auto decorator
                let traits = if decorator.arguments.is_empty() {
                    // Smart inference: no arguments, so infer traits based on field types
                    self.infer_derivable_traits(s)
                } else {
                    // Explicit trait list still merges with inference so @auto(Clone) keeps Debug, etc.
                    let mut explicit_traits = Vec::new();
                    for (_key, expr) in &decorator.arguments {
                        if let Expression::Identifier {
                            name: trait_name, ..
                        } = expr
                        {
                            explicit_traits.push(trait_name.clone());
                        }
                    }
                    CodeGenerator::merge_standard_derive_traits(
                        explicit_traits,
                        self.infer_derivable_traits(s),
                    )
                };

                if !traits.is_empty() {
                    output.push_str(&format!("#[derive({})]\n", traits.join(", ")));
                    derives_deserialize |= traits.iter().any(|t| t == "Deserialize");

                    // Track if this struct has PartialEq for enum derive inference
                    if traits.iter().any(|t| t == "PartialEq") {
                        // Note: partial_eq_types is already populated in pre-pass, no need to insert here
                    }
                }
            } else if decorator.is(DecoratorKind::Derive) {
                // Special handling for @derive decorator - generates #[derive(Trait1, Trait2)]
                let mut traits = Vec::new();
                decorator.collect_trait_identifiers(&mut traits);
                if !traits.is_empty() {
                    let user_requested_copy = DerivableTrait::Copy.listed_in(&traits);
                    let mut inferred = self.infer_derivable_traits(s);
                    if !user_requested_copy {
                        DerivableTrait::Copy.remove_from(&mut inferred);
                    }
                    let merged = CodeGenerator::merge_standard_derive_traits(traits, inferred);
                    output.push_str(&format!("#[derive({})]\n", merged.join(", ")));
                    derives_deserialize |= merged.iter().any(|t| t == "Deserialize");

                    if DerivableTrait::Copy.listed_in(&merged) {
                        self.copy_types_registry.insert(s.name.clone());
                        if user_requested_copy {
                            self.explicit_copy_types_registry.insert(s.name.clone());
                        }
                    }
                }
            } else {
                // Map Windjammer decorator to Rust attribute
                let rust_attr = self.map_decorator(&decorator.name);
                if decorator.arguments.is_empty() {
                    output.push_str(&format!("#[{}]\n", rust_attr));
                } else {
                    output.push_str(&format!("#[{}(", rust_attr));
                    let args: Vec<String> = decorator
                        .arguments
                        .iter()
                        .map(|(key, expr)| {
                            format!("{} = {}", key, self.generate_expression_immut(expr))
                        })
                        .collect();
                    output.push_str(&args.join(", "));
                    output.push_str(")]\n");
                }
            }
        }

        // WINDJAMMER PHILOSOPHY: Auto-derive common traits for simple structs
        // If a struct has no @auto or @derive decorator, but all fields are primitive/Copy types,
        // automatically add Clone, Copy, Debug, PartialEq - this is what the user would want 90% of the time
        let has_derive_decorator = s
            .decorators
            .iter()
            .any(|d| d.is(DecoratorKind::Auto) || d.is(DecoratorKind::Derive));
        if !has_derive_decorator {
            let inferred_traits = self.infer_derivable_traits(s);
            if !inferred_traits.is_empty() {
                output.push_str(&format!("#[derive({})]\n", inferred_traits.join(", ")));
                derives_deserialize |= inferred_traits.iter().any(|t| t == "Deserialize");

                // TDD FIX: Register this struct as Copy if it was inferred
                // This allows other structs to know this type is Copy when checking their fields
                if DerivableTrait::Copy.listed_in(&inferred_traits) {
                    self.copy_types_registry.insert(s.name.clone());
                }
            }
        }

        // CRITICAL: All Windjammer structs must use #[repr(C)] to guarantee
        // field ordering matches declaration order. Without this, Rust may
        // reorder fields for optimization, corrupting GPU uniform buffers
        // and any code that depends on memory layout (to_bytes, FFI, etc.).
        // ADR-0027: decoding JSON (and TOML/YAML) rejects fields the struct does not declare.
        if derives_deserialize && s.tuple_fields.is_none() && !s.fields.is_empty() && !json_allows_unknown(&s.decorators) {
            output.push_str("#[serde(deny_unknown_fields)]\n");
        }
        output.push_str("#[repr(C)]\n");

        // Add struct declaration with type parameters
        let pub_prefix = if s.is_pub { "pub " } else { "" };
        output.push_str(&format!("{}struct ", pub_prefix));
        output.push_str(&s.name);
        if !s.type_params.is_empty() {
            output.push('<');
            output.push_str(&self.format_type_params(&s.type_params));
            output.push('>');
        }

        // Add where clause if present
        output.push_str(&codegen_helpers::format_where_clause(&s.where_clause));

        // Check for tuple struct: struct Name(T1, T2);
        if let Some(tuple_types) = &s.tuple_fields {
            self.tuple_struct_names.insert(s.name.clone());
            output.push('(');
            let fields: Vec<String> = tuple_types
                .iter()
                .map(|t| format!("pub {}", self.type_to_rust(t)))
                .collect();
            output.push_str(&fields.join(", "));
            output.push_str(");");
            return output;
        }

        // Check if this is a unit struct (no fields)
        if s.fields.is_empty() {
            // Unit struct - end with semicolon
            output.push(';');
            return output;
        }

        output.push_str(" {\n");

        for field in &s.fields {
            // Emit doc comment for field if present
            if let Some(doc) = &field.doc_comment {
                for line in doc.lines() {
                    output.push_str(&format!("    /// {}\n", line.trim()));
                }
            }

            // Generate decorators for the field (convert to Rust attributes)
            if derives_deserialize {
                if let Some(wire) = json_rename(&field.decorators) {
                    output.push_str(&format!("    #[serde(rename = {:?})]\n", wire));
                }
            }
            for decorator in field.decorators.iter().filter(|d| !d.is(DecoratorKind::Json)) {
                // Handle @arg decorator specially - it's a clap field attribute
                if decorator.is(DecoratorKind::Arg) {
                    output.push_str("    #[arg(");
                    let args: Vec<String> = decorator
                        .arguments
                        .iter()
                        .map(|(key, expr)| {
                            // Handle special cases for clap arguments
                            match key.as_str() {
                                "short" => {
                                    // short takes a character literal
                                    format!("short = {}", self.generate_expression_immut(expr))
                                }
                                "long" => {
                                    // long takes a string literal
                                    format!("long = {}", self.generate_expression_immut(expr))
                                }
                                "default_value" => {
                                    format!(
                                        "default_value = {}",
                                        self.generate_expression_immut(expr)
                                    )
                                }
                                "help" => {
                                    format!("help = {}", self.generate_expression_immut(expr))
                                }
                                _ => format!("{} = {}", key, self.generate_expression_immut(expr)),
                            }
                        })
                        .collect();
                    output.push_str(&args.join(", "));
                    output.push_str(")]\n");
                } else {
                    // Generic decorator handling
                    output.push_str(&format!("    #[{}(", decorator.name));
                    let args: Vec<String> = decorator
                        .arguments
                        .iter()
                        .map(|(key, expr)| {
                            format!("{} = {}", key, self.generate_expression_immut(expr))
                        })
                        .collect();
                    output.push_str(&args.join(", "));
                    output.push_str(")]\n");
                }
            }
            // In Windjammer, pub struct implies pub fields — the language doesn't
            // have Rust-style per-field privacy.  If the user explicitly marked the
            // struct pub, every field is accessible from sibling modules.
            let pub_keyword = if field.is_pub || s.is_pub { "pub " } else { "" };
            let effective_ty = self
                .struct_field_types
                .get(&s.name)
                .and_then(|m| m.get(&field.name))
                .unwrap_or(&field.field_type);
            output.push_str(&format!(
                "    {}{}: {},\n",
                pub_keyword,
                field.name,
                self.type_to_rust(&crate::codegen::rust::stored_callables::stored_field_type(effective_ty))
            ));
        }

        output.push('}');

        // WINDJAMMER PHILOSOPHY: Auto-generate to_bytes() for structs with only
        // GPU-serializable fields (f32, u32, i32, bool, fixed-size arrays of those).
        // This eliminates manual byte management for GPU uniform uploads and ensures
        // correct bit patterns for all types. The compiler does the hard work.
        // A user-defined `to_bytes` wins: generating ours too would be a duplicate definition (E0592).
        if !s.fields.is_empty()
            && s.fields
                .iter()
                .all(|f| Self::is_gpu_serializable_type(&f.field_type))
            && !self.method_exists_on_type_name(&s.name, "to_bytes")
        {
            output.push_str(&Self::generate_to_bytes_impl(s));
        }

        output
    }

    /// Returns true if a type can be serialized to fixed-size GPU-compatible bytes.
    fn is_gpu_serializable_type(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Float    // f64 -> but typically f32 in context
            | Type::Bool
            | Type::Int    // i64
            | Type::Int32  // i32
            | Type::Uint // u64
        ) || matches!(ty, Type::Custom(name) if matches!(name.as_str(), "f32" | "u32" | "i32" | "f64" | "u64" | "i64" | "u8" | "i8" | "u16" | "i16" | "usize" | "isize"))
            || matches!(ty, Type::Array(inner, _) if Self::is_gpu_serializable_type(inner))
    }

    /// Generates an impl block with `to_bytes(&self) -> Vec<u8>` for GPU-serializable structs.
    fn generate_to_bytes_impl(s: &StructDecl) -> String {
        let mut out = String::new();
        out.push_str(&format!("\nimpl {} {{\n", s.name));
        out.push_str("    pub fn to_bytes(&self) -> Vec<u8> {\n");

        // Calculate total byte size for capacity hint
        let cap = s
            .fields
            .iter()
            .map(|f| Self::byte_size_of_type(&f.field_type))
            .sum::<usize>();
        out.push_str(&format!(
            "        let mut __bytes = Vec::with_capacity({});\n",
            cap
        ));

        for field in &s.fields {
            Self::emit_field_serialization(
                &mut out,
                &format!("self.{}", field.name),
                &field.field_type,
            );
        }

        out.push_str("        __bytes\n");
        out.push_str("    }\n");
        out.push_str("}\n");
        out
    }

    fn byte_size_of_type(ty: &Type) -> usize {
        match ty {
            Type::Float => 8, // f64
            Type::Int => 8,   // i64
            Type::Uint => 8,  // u64
            Type::Int32 => 4, // i32
            Type::Bool => 4,  // GPU bools are u32
            Type::Custom(name) => match name.as_str() {
                "f32" | "u32" | "i32" => 4,
                "f64" | "u64" | "i64" => 8,
                "u8" | "i8" => 1,
                "u16" | "i16" => 2,
                "usize" | "isize" => 8,
                _ => 4,
            },
            Type::Array(inner, n) => Self::byte_size_of_type(inner) * n,
            _ => 4,
        }
    }

    fn emit_field_serialization(out: &mut String, expr: &str, ty: &Type) {
        match ty {
            Type::Bool => {
                // GPU bools are 4 bytes (u32): true=1, false=0
                out.push_str(&format!(
                    "        __bytes.extend_from_slice(&(if {} {{ 1u32 }} else {{ 0u32 }}).to_ne_bytes());\n",
                    expr
                ));
            }
            Type::Array(inner, _) => {
                out.push_str(&format!("        for __el in &{} {{\n", expr));
                let mut inner_out = String::new();
                Self::emit_field_serialization(&mut inner_out, "__el", inner);
                // Indent inner serialization by one extra level
                for line in inner_out.lines() {
                    if !line.is_empty() {
                        out.push_str("    ");
                    }
                    out.push_str(line);
                    out.push('\n');
                }
                out.push_str("        }\n");
            }
            _ => {
                // f32, u32, i32, f64, u64, i64, etc. - all have to_ne_bytes()
                out.push_str(&format!(
                    "        __bytes.extend_from_slice(&{}.to_ne_bytes());\n",
                    expr
                ));
            }
        }
    }

    /// `impl Trait for int` names a Windjammer primitive alias; Rust needs the concrete type.
    pub(super) fn rust_impl_target_name(type_name: &str) -> String {
        match type_name {
            "int" => "i64",
            "uint" => "u64",
            "float" => "f64",
            "string" => "String",
            other => other,
        }
        .to_string()
    }

    /// The Rust text of an impl's target type: the head as `rust_impl_target_name` maps it, and the parsed type
    /// arguments (`Reg<int, Map<string, int>>`) rendered by the same mapper as every other type.
    pub(super) fn rust_impl_target(&self, impl_block: &ImplBlock) -> String {
        if impl_block.target_type_args.is_empty() {
            return Self::rust_impl_target_name(&impl_block.type_name);
        }
        let head = impl_block.type_name.split('<').next().unwrap_or(&impl_block.type_name);
        let args: Vec<String> = impl_block.target_type_args.iter().map(|t| self.type_to_rust(t)).collect();
        format!("{}<{}>", Self::rust_impl_target_name(head), args.join(", "))
    }

    pub(super) fn generate_enum(&mut self, e: &EnumDecl) -> String {
        let mut output = String::new();

        // register variant payload shapes before Copy/unit-enum decisions at
        // call sites that may emit later in the same program pass.
        self.collect_enum_variant_types(e);

        // WINDJAMMER PHILOSOPHY: Auto-derive common traits for enums
        // All enums get Clone, Debug by default
        // Only add PartialEq if ALL variants support it
        // Unit-only enums (no data) also get Copy
        let mut traits = vec!["Clone".to_string(), "Debug".to_string()];

        // Check if all variants support PartialEq
        let all_variants_partial_eq = self.all_enum_variants_are_partial_eq(&e.variants);
        if all_variants_partial_eq {
            traits.push("PartialEq".to_string());
        }

        // WINDJAMMER PHILOSOPHY: Auto-derive Copy for enums when ALL variant fields are Copy types.
        // This includes unit-only enums (trivially Copy) and data-carrying enums where
        // every field in every variant is a Copy type (i32, f32, bool, etc.).
        // Enums with String, Vec, or other non-Copy fields should NOT get Copy.
        let all_variants_copy = self.all_enum_variants_are_copy(&e.variants);
        if all_variants_copy {
            DerivableTrait::Copy.push_onto(&mut traits);
            self.copy_types_registry.insert(e.name.clone());
        }
        if self.enum_is_serde_derivable(e) {
            traits.push("Serialize".to_string());
            traits.push("Deserialize".to_string());
        }
        // Traits the user listed in `@derive(..)` (`Eq`, `PartialOrd`, `Ord`, `Hash`, ..) are honored too;
        // without them `a < b` on a `@derive(PartialOrd)` enum compiled to E0369 while the interpreter ran it.
        if !e.derives.is_empty() {
            traits = CodeGenerator::merge_standard_derive_traits(e.derives.clone(), traits);
        }
        self.drop_hand_implemented_traits(&e.name, &mut traits);
        // a `Copy` the user asked for is a Copy type to the rest of codegen, as for a struct
        if DerivableTrait::Copy.listed_in(&traits) {
            self.copy_types_registry.insert(e.name.clone());
            if DerivableTrait::Copy.listed_in(&e.derives) {
                self.explicit_copy_types_registry.insert(e.name.clone());
            }
        }
        if !traits.is_empty() {
            output.push_str(&format!("#[derive({})]\n", traits.join(", ")));
        }

        let pub_prefix = if e.is_pub { "pub " } else { "" };
        output.push_str(&format!("{}enum {}", pub_prefix, e.name));

        // Generate generic parameters: enum Option<T>, enum Result<T, E>
        if !e.type_params.is_empty() {
            output.push('<');
            output.push_str(&self.format_type_params(&e.type_params));
            output.push('>');
        }

        output.push_str(" {\n");

        for variant in &e.variants {
            // Emit doc comment for variant if present
            if let Some(doc) = &variant.doc_comment {
                for line in doc.lines() {
                    output.push_str(&format!("    /// {}\n", line.trim()));
                }
            }

            use crate::parser::EnumVariantData;
            match &variant.data {
                EnumVariantData::Unit => {
                    output.push_str(&format!("    {},\n", variant.name));
                }
                EnumVariantData::Tuple(types) => {
                    let type_strs: Vec<String> =
                        types.iter().map(|t| self.type_to_rust(t)).collect();
                    output.push_str(&format!(
                        "    {}({}),\n",
                        variant.name,
                        type_strs.join(", ")
                    ));
                }
                EnumVariantData::Struct(fields) => {
                    let field_strs: Vec<String> = fields
                        .iter()
                        .map(|(name, ty)| format!("{}: {}", name, self.type_to_rust(ty)))
                        .collect();
                    output.push_str(&format!(
                        "    {} {{ {} }},\n",
                        variant.name,
                        field_strs.join(", ")
                    ));
                }
            }
        }

        output.push('}');
        output
    }

    pub(super) fn generate_trait_with_analysis(
        &mut self,
        trait_decl: &crate::parser::TraitDecl<'ast>,
        analyzed: &[AnalyzedFunction<'ast>],
    ) -> String {
        // RECURSION GUARD: Prevent infinite recursion during trait generation
        // This can happen if the same trait is generated multiple times in a cycle
        if self.generating_traits.contains(&trait_decl.name) {
            crate::neprintln!(
                "⚠️  TRAIT RECURSION GUARD: Skipping trait {} (already generating)",
                trait_decl.name
            );
            crate::neprintln!(
                "   Currently generating {} traits: {:?}",
                self.generating_traits.len(),
                self.generating_traits
            );
            crate::neprintln!("   🚨 WARNING: Returning EMPTY STRING for this trait!");
            return String::new(); // Return empty to break the cycle
        }

        // Add to generating set
        self.generating_traits.insert(trait_decl.name.clone());

        let mut output = String::new();

        // TODO: Add is_pub field to TraitDecl and check it properly
        // For now, always emit pub for traits (the common case)
        output.push_str("pub trait ");
        output.push_str(&trait_decl.name);

        // Generate generic parameters: trait From<T> { ... }
        if !trait_decl.generics.is_empty() {
            output.push('<');
            output.push_str(&trait_decl.generics.join(", "));
            output.push('>');
        }

        // Generate supertraits: trait Manager: Employee + Person
        if !trait_decl.supertraits.is_empty() {
            output.push_str(": ");
            output.push_str(&trait_decl.supertraits.join(" + "));
        }

        output.push_str(" {\n");
        self.indent_level += 1;

        // Generate associated type declarations: type Item;
        for assoc_type in &trait_decl.associated_types {
            output.push_str(&self.indent());
            output.push_str(&format!("type {};\n", assoc_type.name));
        }

        if !trait_decl.associated_types.is_empty() {
            output.push('\n');
        }

        // Generate trait methods
        for method in &trait_decl.methods {
            // THE WINDJAMMER WAY: Look up analyzed data for this method
            // Priority: 1) Global cross-file inferred (analyzed_trait_methods)
            //           2) Local analyzed (for default implementations)
            let analyzed_method =
                if let Some(trait_methods) = self.analyzed_trait_methods.get(&trait_decl.name) {
                    if let Some(global_analysis) = trait_methods.get(&method.name) {
                        // Use global cross-file inferred analysis
                        Some(global_analysis)
                    } else if method.body.is_some() {
                        // Fallback to local analysis for default impl
                        analyzed.iter().find(|f| f.decl.name == method.name)
                    } else {
                        None
                    }
                } else if method.body.is_some() {
                    // No global analysis available, use local for default impl
                    analyzed.iter().find(|f| f.decl.name == method.name)
                } else {
                    None
                };
            output.push_str(&self.indent());

            if method.is_async {
                output.push_str("async ");
            }

            let generics = self.angle_type_params(&method.type_params);
            output.push_str(&format!("fn {}{}", method.name, generics));
            output.push('(');

            // TDD FIX: Trait Method Ownership Inference
            // THE WINDJAMMER WAY: If trait method has no explicit self parameter,
            // infer it automatically based on the method type:
            // - Associated functions returning Self → No self (constructor)
            // - All other methods → inferred from impl bodies or default &mut self
            let has_self_param = method.parameters.iter().any(|p| p.name == "self");

            // Structural detection: a method that returns Self or the trait's type and has no self
            // parameter is an associated function (constructor), not an instance method.
            let returns_self = matches!(
                &method.return_type,
                Some(Type::Custom(name)) if name == "Self"
            );
            let returns_trait_type = matches!(
                &method.return_type,
                Some(Type::Custom(name)) if name == &trait_decl.name
            );
            let is_associated_fn = !has_self_param && (returns_self || returns_trait_type);

            let mut params: Vec<String> = Vec::new();

            // Add self parameter if missing and not an associated function
            if !has_self_param && !is_associated_fn {
                let returns_bare_self = returns_self;
                // Check if we have analyzed ownership for this method
                let self_ownership = if let Some(analyzed) = analyzed_method {
                    analyzed.inferred_ownership.get("self").copied()
                } else if let Some(trait_methods) =
                    self.analyzed_trait_methods.get(&trait_decl.name)
                {
                    trait_methods
                        .get(&method.name)
                        .and_then(|m| m.inferred_ownership.get("self").copied())
                } else {
                    None
                };

                // Associated function: `fn create() -> Self` has no receiver — do not emit &mut self.
                if !(self_ownership.is_none() && returns_bare_self) {
                    let self_param = match self_ownership {
                        Some(OwnershipMode::Borrowed) => "&self",
                        Some(OwnershipMode::MutBorrowed) | None => "&mut self",
                        Some(OwnershipMode::Owned) => "self",
                    };
                    params.push(self_param.to_string());
                }
            }

            // Generate parameters
            // NOTE: Trait method signatures cannot have 'mut' keyword in Rust
            // Only implementations can have 'mut self' or 'mut param'
            let method_params: Vec<String> = method
                .parameters
                .iter()
                .map(|param| {
                    if let Some(r) = super::function_self_helpers::declared_receiver(param) { return r.to_string(); }
                    // THE WINDJAMMER WAY: use the analyzer's ownership, which has inferred
                    // the most permissive signature needed based on ALL implementations!
                    let ownership = if let Some(analyzed) = analyzed_method {
                        // Has default implementation OR global cross-file analysis - use analyzer's inferred ownership
                        match analyzed.inferred_ownership.get(&param.name) {
                            Some(OwnershipMode::Borrowed) => OwnershipHint::Ref,
                            Some(OwnershipMode::MutBorrowed) => OwnershipHint::Mut,
                            Some(OwnershipMode::Owned) => OwnershipHint::Owned,
                            None => param.ownership.clone(), // Fallback to AST
                        }
                    } else {
                        // No default implementation - check analyzed_trait_methods
                        // The analyzer has inferred the signature from ALL impls!
                        if let Some(trait_methods) =
                            self.analyzed_trait_methods.get(&trait_decl.name)
                        {
                            if let Some(method_analysis) = trait_methods.get(&method.name) {
                                if let Some(inferred_ownership) =
                                    method_analysis.inferred_ownership.get(&param.name)
                                {
                                    match inferred_ownership {
                                        OwnershipMode::Borrowed => OwnershipHint::Ref,
                                        OwnershipMode::MutBorrowed => OwnershipHint::Mut,
                                        OwnershipMode::Owned => OwnershipHint::Owned,
                                    }
                                } else {
                                    param.ownership.clone()
                                }
                            } else {
                                // Fallback to AST
                                param.ownership.clone()
                            }
                        } else {
                            // Fallback to AST
                            param.ownership.clone()
                        }
                    };

                    // THE WINDJAMMER WAY: Check if param.type_ already contains a reference
                    // If so, don't add another & (prevents &&Input bug)
                    let type_already_has_ref =
                        matches!(param.type_, Type::Reference(_) | Type::MutableReference(_));

                    let type_str = match &ownership {
                        OwnershipHint::Owned => {
                            if param.name == "self" {
                                // Trait signatures: just 'self' (no 'mut')
                                return "self".to_string();
                            }
                            // Trait signatures: no 'mut' for parameters
                            return format!("{}: {}", param.name, self.type_to_rust(&param.type_));
                        }
                        OwnershipHint::Ref => {
                            if param.name == "self" {
                                return "&self".to_string();
                            }
                            // CRITICAL FIX: If type already has &, don't add another!
                            if type_already_has_ref {
                                self.type_to_rust(&param.type_) // Already has &
                            } else {
                                format!("&{}", self.type_to_rust(&param.type_))
                            }
                        }
                        OwnershipHint::Mut => {
                            if param.name == "self" {
                                return "&mut self".to_string();
                            }
                            // CRITICAL FIX: If type already has &mut, don't add another!
                            if type_already_has_ref {
                                self.type_to_rust(&param.type_) // Already has &mut
                            } else {
                                format!("&mut {}", self.type_to_rust(&param.type_))
                            }
                        }
                        OwnershipHint::Inferred => {
                            // TRAIT SIGNATURES: Default to &self for trait methods
                            // This prevents E0277 (Self not Sized) errors
                            if param.name == "self" {
                                return "&self".to_string();
                            }
                            // Owned parameter (no &)
                            self.type_to_rust(&param.type_)
                        }
                    };

                    format!("{}: {}", param.name, type_str)
                })
                .collect();

            // Append method parameters to params (which may already have self)
            params.extend(method_params);

            output.push_str(&params.join(", "));
            output.push(')');

            // Return type
            if let Some(ret_type) = &method.return_type {
                output.push_str(" -> ");
                output.push_str(&self.type_to_rust(ret_type));
            }

            // Default implementation (if provided)
            if let Some(body) = &method.body {
                output.push_str(" {\n");
                self.indent_level += 1;

                // THE WINDJAMMER WAY: Handle implicit returns in default trait methods.
                // The last expression in a block must NOT have a trailing semicolon
                // if it's the return value. `0;` evaluates to `()`, not `i32`.
                let body_len = body.len();
                for (i, stmt) in body.iter().enumerate() {
                    let is_last = i == body_len - 1;

                    if is_last && matches!(stmt, Statement::Expression { .. }) {
                        // Last statement is an expression - generate without semicolon
                        // (it's the implicit return value of the default implementation)
                        if let Statement::Expression { expr, .. } = stmt {
                            output.push_str(&self.indent());
                            output.push_str(&self.trait_default_tail(expr, &method.return_type));
                            output.push('\n');
                        }
                    } else {
                        output.push_str(&self.generate_statement(stmt));
                    }
                }

                self.indent_level -= 1;
                output.push_str(&self.indent());
                output.push_str("}\n");
            } else {
                output.push_str(";\n");
            }
        }

        self.indent_level -= 1;
        output.push('}');

        // Remove from generating set before returning
        self.generating_traits.remove(&trait_decl.name);

        output
    }

    pub(super) fn generate_impl(
        &mut self,
        impl_block: &ImplBlock<'ast>,
        analyzed: &[AnalyzedFunction<'ast>],
    ) -> String {
        let mut output = String::new();

        // Check if this impl block has @export or @wasm_bindgen decorator
        let has_wasm_export = impl_block
            .decorators
            .iter()
            .any(|d| d.is(DecoratorKind::Export) || d.is(DecoratorKind::WasmBindgen));

        output.push_str(&self.impl_decorator_attributes(impl_block));

        // Generate impl with type parameters
        let header_start = output.len();
        output.push_str("impl");
        if !impl_block.type_params.is_empty() {
            output.push('<');
            output.push_str(&self.format_type_params(&impl_block.type_params));
            output.push('>');
        } else if let Some(inferred) =
            super::codegen_helpers::infer_impl_header_type_params_from_type_name(
                &impl_block.type_name,
            )
        {
            // Rust requires `impl<T> Foo<T>` when the user wrote `impl Foo<T>` (no `impl<T>`).
            output.push('<');
            output.push_str(&inferred.join(", "));
            output.push('>');
        }
        output.push(' ');

        if let Some(trait_name) = &impl_block.trait_name {
            // Trait implementation: impl<T> Trait<TypeArgs> for Type<T>
            output.push_str(trait_name);

            // Generate trait type arguments if present: From<int> -> From<i64>
            if let Some(type_args) = &impl_block.trait_type_args {
                output.push('<');
                let args_str: Vec<String> =
                    type_args.iter().map(|t| self.type_to_rust(t)).collect();
                output.push_str(&args_str.join(", "));
                output.push('>');
            }

            output.push_str(&format!(" for {}", self.rust_impl_target(impl_block)));
        } else {
            // Inherent implementation: impl<T> Type<T>
            output.push_str(&self.rust_impl_target(impl_block));
        }

        // Generic impl header type params (for per-method where clauses).
        let merged_where = impl_block.where_clause.clone();
        let where_text = codegen_helpers::format_where_clause(&merged_where);
        output.push_str(&where_text);

        output.push_str(" {\n");

        self.indent_level += 1;

        // Generate associated type implementations: type Item = i32;
        for assoc_type in &impl_block.associated_types {
            output.push_str(&self.indent());
            output.push_str(&format!("type {}", assoc_type.name));
            if let Some(concrete_type) = &assoc_type.concrete_type {
                output.push_str(&format!(" = {};\n", self.type_to_rust(concrete_type)));
            } else {
                output.push_str(";\n");
            }
        }

        let inferred_output = Self::inferred_operator_output(impl_block).map(|ret| format!("type Output = {};\n", self.type_to_rust(ret)));
        if let Some(decl) = &inferred_output {
            output.push_str(&self.indent());
            output.push_str(decl);
        }
        if !impl_block.associated_types.is_empty() || inferred_output.is_some() {
            output.push('\n');
        }

        // Store the wasm export flag and trait impl flag for use in generate_function
        let old_in_wasm_impl = self.in_wasm_bindgen_impl;
        let old_in_trait_impl = self.in_trait_impl;
        let old_trait_impl_name = self.current_trait_impl_name.take();
        self.in_wasm_bindgen_impl = has_wasm_export;
        self.in_trait_impl = impl_block.trait_name.is_some();
        // E0053 FIX: Track trait name so impl methods use trait's ownership (not impl's inferred)
        self.current_trait_impl_name = impl_block.trait_name.clone();

        // Pre-classify methods as instance (takes self) vs static for Self:: vs self. dispatch.
        // A method is instance if: it has explicit self, analyzer inferred self, or it accesses fields.
        let mut instance_methods: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for func in &impl_block.functions {
            let has_explicit_self = func.parameters.iter().any(|p| p.name == "self");
            let has_inferred_self = analyzed
                .iter()
                .find(|af| Self::analyzed_matches_impl_ast(af, func, &impl_block.trait_name))
                .map(|af| af.inferred_ownership.contains_key("self"))
                .unwrap_or(false);
            let accesses_fields = if !self.current_struct_fields.is_empty() {
                let local_bindings = self_analysis::collect_local_bindings(&func.body);
                let ctx = self_analysis::AnalysisContext::with_locals(
                    &func.parameters,
                    &self.current_struct_fields,
                    &local_bindings,
                )
                .with_field_type_lookup(
                    self.current_struct_name.as_deref(),
                    Some(&self.struct_field_types),
                    Some(&self.signature_registry),
                );
                self_analysis::function_accesses_fields(&ctx, func)
                    || self_analysis::function_mutates_fields(&ctx, func)
            } else {
                false
            };
            if has_explicit_self || has_inferred_self || accesses_fields {
                instance_methods.insert(func.name.clone());
            }
            if super::self_analysis::function_returns_self_field_with_name(func, &func.name) {
                let base = impl_block
                    .type_name
                    .split('<')
                    .next()
                    .unwrap_or(&impl_block.type_name);
                self.trivial_copy_field_accessors
                    .insert(format!("{base}::{}", func.name));
                self.trivial_copy_field_accessors
                    .insert(format!("{}::{}", impl_block.type_name, func.name));
            }
        }
        self.current_impl_instance_methods = instance_methods;

        let mut consuming_methods: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for func in &impl_block.functions {
            if super::self_analysis::function_consumes_self(func)
                || super::self_analysis::function_return_moves_self_fields(func)
                || super::self_analysis::function_matches_on_self(func)
                || super::self_analysis::function_flows_self_through_local(func)
                || super::self_analysis::function_iterates_self_field_consuming(
                    func,
                    Some(&self.signature_registry),
                )
            {
                // P3.520/P3.522: same-field writeback is `&mut self`, not a consuming
                // move. Keep it out of this set so the pre-pass can upgrade callers
                // that appear above the callee in source order (no `self.clone()`).
                if !super::self_analysis::function_writeback_replaces_moved_self_fields(func) {
                    consuming_methods.insert(func.name.clone());
                    continue;
                }
            }
            if let Some(analyzed_func) = analyzed
                .iter()
                .find(|af| Self::analyzed_matches_impl_ast(af, func, &impl_block.trait_name))
            {
                // Only trust the analyzer's Owned inference when corroborated by
                // source-level evidence (calling a consuming method, returning Self, etc.).
                // Stale declaration stubs in multipass builds can produce false Owned.
                if analyzed_func
                    .inferred_ownership
                    .get("self")
                    .is_some_and(|o| *o == OwnershipMode::Owned)
                {
                    let has_source_evidence = self.method_returns_impl_struct(func);
                    if has_source_evidence {
                        consuming_methods.insert(func.name.clone());
                        continue;
                    }
                }
                let returns_self = self.method_returns_impl_struct(func);
                let body_modifies = super::self_analysis::function_modifies_self(
                    func,
                    Some(&self.signature_registry),
                    Some(&impl_block.type_name),
                    Some(&self.struct_field_types),
                    Some(&self.self_receiver_upgrades),
                );
                if returns_self && body_modifies {
                    consuming_methods.insert(func.name.clone());
                }
            }
        }
        self.current_impl_consuming_self_methods = consuming_methods;

        // Fixed-point pre-pass: record &mut self upgrades before generating methods so
        // `self.callee()` in callers above callees in source order sees accurate mutability.
        // Clone the upgrades map once (not per-iteration) and batch-apply new entries to
        // avoid O(structs * methods^2) allocation cost on large projects.
        // Skip methods already identified as consuming (owned self) — those need `mut self`,
        // not `&mut self`.
        {
            let struct_name = impl_block.type_name.clone();
            let max_iters = impl_block.functions.len().max(1);
            let mut snapshot = self.self_receiver_upgrades.clone();
            for _ in 0..max_iters {
                let mut new_upgrades = Vec::new();
                for func in &impl_block.functions {
                    // Consuming methods stay owned *unless* they call a sibling that
                    // this pre-pass already recorded as `&mut self` (P3.522:
                    // `handle_http` → `handle_method` → `check_rate`). 
                    // field-ctor moves do not call a MutBorrowed sibling.
                    if self
                        .current_impl_consuming_self_methods
                        .contains(&func.name)
                        && !self.function_calls_self_with_recorded_receiver(
                            func,
                            OwnershipMode::MutBorrowed,
                        )
                    {
                        continue;
                    }
                    // P3.584: move field A into a ctor then assign field B
                    // needs owned `mut self` — do not pre-upgrade to `&mut self`.
                    if self.self_field_partial_move_needs_owned_receiver(func) {
                        continue;
                    }
                    let qualified = format!("{}::{}", struct_name, func.name);
                    if snapshot.contains_key(&qualified) {
                        continue;
                    }
                    let body_modifies = super::self_analysis::function_modifies_self(
                        func,
                        Some(&self.signature_registry),
                        Some(&struct_name),
                        Some(&self.struct_field_types),
                        Some(&snapshot),
                    );
                    if body_modifies {
                        new_upgrades.push(qualified);
                    }
                }
                if new_upgrades.is_empty() {
                    break;
                }
                for key in new_upgrades {
                    snapshot.insert(key.clone(), OwnershipMode::MutBorrowed);
                    self.self_receiver_upgrades
                        .insert(key, OwnershipMode::MutBorrowed);
                }
            }
        }

        self.note_impl_type_params(impl_block);

        for func in &impl_block.functions {
            self.register_impl_ast_method_formals(&impl_block.type_name, func);
        }

        // Self:: static calls and sibling impl blocks need converged signatures registered
        // before any function body is emitted (forward-ref within same struct).
        // Two passes: callee borrow promotion (e.g. `key` → `has_key(&Key)`) may chain.
        for _ in 0..4 {
            for analyzed_func in analyzed {
                let Some(parent_name) = analyzed_func.decl.parent_type.as_ref() else {
                    continue;
                };
                if parent_name != &impl_block.type_name {
                    continue;
                }
                if analyzed_func.decl.impl_trait != impl_block.trait_name {
                    continue;
                }
                if analyzed_func.decl.is_extern {
                    continue;
                }
                self.select_ir_function_for(&analyzed_func.decl.name);
                self.register_impl_method_signature_from_analyzed(
                    &impl_block.type_name,
                    &analyzed_func.decl,
                    analyzed_func,
                );
            }
        }

        // Full prepare+register for every sibling method before any body is emitted so
        // forward refs (put_value → key_in_latest_base) see converged &Key signatures.
        // Stubs/delegates that keep owned params must prepare before mixed forwarders (put_value).
        let mut sibling_prepare: Vec<&AnalyzedFunction<'_>> = analyzed
            .iter()
            .filter(|af| {
                af.decl.parent_type.as_deref() == Some(impl_block.type_name.as_str())
                    && af.decl.impl_trait == impl_block.trait_name
                    && !af.decl.is_extern
            })
            .collect();
        sibling_prepare.sort_by_key(|af| {
            af.decl.parameters.iter().any(|p| {
                p.name != "self"
                    && self.param_passed_to_borrowing_callee(
                        af.decl.body.as_slice(),
                        &p.name,
                        &af.decl,
                    )
            }) as u8
        });
        for _ in 0..4 {
            for analyzed_func in &sibling_prepare {
                self.select_ir_function_for(&analyzed_func.decl.name);
                self.prepare_codegen_environment_for_regular_function(analyzed_func);
            }
        }

        // Refresh registry from converged emitted formals so forward refs (put_value →
        // apply_patch_put) see `&Key` before any body emits. register_impl_method_signature
        // skips when emitted_rust_ref_params is already set, so use formal refresh directly.
        for analyzed_func in &sibling_prepare {
            self.select_ir_function_for(&analyzed_func.decl.name);
            self.prepare_codegen_environment_for_regular_function(analyzed_func);
            self.preregister_function_formals_in_registry(analyzed_func);
        }

        // Re-register analyzed borrow metadata for call-site ownership inference.
        for _ in 0..4 {
            for analyzed_func in analyzed {
                let Some(parent_name) = analyzed_func.decl.parent_type.as_ref() else {
                    continue;
                };
                if parent_name != &impl_block.type_name {
                    continue;
                };
                if analyzed_func.decl.impl_trait != impl_block.trait_name {
                    continue;
                }
                if analyzed_func.decl.is_extern {
                    continue;
                }
                self.select_ir_function_for(&analyzed_func.decl.name);
                self.register_impl_method_signature_from_analyzed(
                    &impl_block.type_name,
                    &analyzed_func.decl,
                    analyzed_func,
                );
            }
        }

        self.current_ir_function = None;
        self.inferred_borrowed_params.clear();
        self.inferred_mut_borrowed_params.clear();
        self.emitted_rust_ref_formals.clear();
        self.str_ref_optimized_params.clear();
        self.current_fn_mixed_forwarder_params.clear();
        self.current_fn_forward_ref_if_params.clear();
        self.current_func_is_pure_forwarding_delegate = false;
        self.current_function_params.clear();
        self.current_function_name = None;
        self.current_function_body.clear();
        self.full_function_body_snapshot.clear();
        self.local_var_types.clear();
        self.explicit_ref_let_bindings.clear();
        self.local_variable_scopes.clear();

        // Emit/formal-register every sibling method before any body so forward refs
        // (set_bool → find_index) and main→callee call sites see converged signatures.
        for func in &impl_block.functions {
            if let Some(analyzed_func) = analyzed
                .iter()
                .find(|af| Self::analyzed_matches_impl_ast(af, func, &impl_block.trait_name))
            {
                self.preregister_function_formals_in_registry(analyzed_func);
            }
        }

        let method_texts = self.emit_impl_methods(impl_block, analyzed, &mut output);

        self.current_impl_instance_methods.clear();
        self.current_impl_consuming_self_methods.clear();
        self.current_impl_generic_type_params.clear();
        self.current_impl_declared_bounds.clear();
        self.in_wasm_bindgen_impl = old_in_wasm_impl;
        self.in_trait_impl = old_in_trait_impl;
        self.current_trait_impl_name = old_trait_impl_name;

        self.indent_level -= 1;
        output.push('}');
        self.add_clone_bound_for_self_clones(&mut output, impl_block, header_start);
        self.lower_dependency_impl(impl_block, &mut output, header_start, &where_text, &method_texts);
        output
    }

    /// Generate automatic trait implementation for @component decorator
    pub(super) fn generate_component_impl(&mut self, s: &StructDecl) -> String {
        let mut output = String::new();

        // For now, generate a marker comment
        // In future iterations, we'll generate actual trait implementations
        output.push_str(&format!(
            "// Component trait implementation for {}\n// TODO: Implement Component trait",
            s.name
        ));

        output
    }

    /// Emit impl methods that are `self`-called from siblings before their callers so
    /// `refresh_method_registry_from_emitted_formals` converges (`apply_patch_put` → `&Value`
    /// before `put_value` body emits `apply_patch_put(key, &value)`).
    pub(super) fn impl_functions_callee_first_order(functions: &[FunctionDecl<'ast>]) -> Vec<usize> {
        use std::collections::{HashSet, VecDeque};

        let names: Vec<&str> = functions.iter().map(|f| f.name.as_str()).collect();
        let name_set: HashSet<&str> = names.iter().copied().collect();
        let n = functions.len();
        let mut indegree = vec![0usize; n];
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); n];

        for (caller_idx, func) in functions.iter().enumerate() {
            let mut callees = std::collections::BTreeSet::new();
            Self::collect_impl_sibling_method_calls_in_body(&func.body, &name_set, &mut callees);
            for callee in callees {
                if !name_set.contains(callee.as_str()) {
                    continue;
                }
                let Some(callee_idx) = names.iter().position(|name| *name == callee.as_str())
                else {
                    continue;
                };
                if callee_idx == caller_idx {
                    continue;
                }
                edges[callee_idx].push(caller_idx);
                indegree[caller_idx] += 1;
            }
        }

        let mut queue: VecDeque<usize> = indegree
            .iter()
            .enumerate()
            .filter(|(_, deg)| **deg == 0)
            .map(|(idx, _)| idx)
            .collect();
        queue.make_contiguous().sort_unstable();
        let mut order = Vec::with_capacity(n);
        while let Some(idx) = queue.pop_front() {
            order.push(idx);
            let mut next: Vec<usize> = std::mem::take(&mut edges[idx]);
            next.sort_unstable();
            for caller in next {
                indegree[caller] -= 1;
                if indegree[caller] == 0 {
                    queue.push_back(caller);
                }
            }
        }
        if order.len() != n {
            (0..n).collect()
        } else {
            order
        }
    }

    fn collect_impl_sibling_method_calls_in_body(
        body: &[&'ast Statement<'ast>],
        sibling_methods: &HashSet<&str>,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        for stmt in body {
            Self::collect_impl_sibling_method_calls_in_statement(stmt, sibling_methods, out);
        }
    }

    fn collect_impl_sibling_method_calls_in_statement(
        stmt: &Statement<'ast>,
        sibling_methods: &HashSet<&str>,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => {
                Self::collect_impl_sibling_method_calls_in_expression(expr, sibling_methods, out);
            }
            Statement::Return { .. } => {}
            Statement::Let {
                value, else_block, ..
            } => {
                Self::collect_impl_sibling_method_calls_in_expression(value, sibling_methods, out);
                if let Some(block) = else_block {
                    Self::collect_impl_sibling_method_calls_in_body(
                        block.as_slice(),
                        sibling_methods,
                        out,
                    );
                }
            }
            Statement::Assignment { value, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(value, sibling_methods, out);
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                Self::collect_impl_sibling_method_calls_in_expression(
                    condition,
                    sibling_methods,
                    out,
                );
                Self::collect_impl_sibling_method_calls_in_body(
                    then_block.as_slice(),
                    sibling_methods,
                    out,
                );
                if let Some(block) = else_block {
                    Self::collect_impl_sibling_method_calls_in_body(
                        block.as_slice(),
                        sibling_methods,
                        out,
                    );
                }
            }
            Statement::While {
                body, condition, ..
            } => {
                Self::collect_impl_sibling_method_calls_in_expression(
                    condition,
                    sibling_methods,
                    out,
                );
                Self::collect_impl_sibling_method_calls_in_body(
                    body.as_slice(),
                    sibling_methods,
                    out,
                );
            }
            Statement::For { body, iterable, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(
                    iterable,
                    sibling_methods,
                    out,
                );
                Self::collect_impl_sibling_method_calls_in_body(
                    body.as_slice(),
                    sibling_methods,
                    out,
                );
            }
            Statement::Loop { body, .. } => {
                Self::collect_impl_sibling_method_calls_in_body(
                    body.as_slice(),
                    sibling_methods,
                    out,
                );
            }
            Statement::Match { value, arms, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(value, sibling_methods, out);
                for arm in arms {
                    Self::collect_impl_sibling_method_calls_in_expression(
                        arm.body,
                        sibling_methods,
                        out,
                    );
                }
            }
            Statement::Defer { statement, .. } => {
                Self::collect_impl_sibling_method_calls_in_statement(
                    statement,
                    sibling_methods,
                    out,
                );
            }
            _ => {}
        }
    }

    fn collect_impl_sibling_method_calls_in_expression(
        expr: &Expression<'ast>,
        sibling_methods: &HashSet<&str>,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        match expr {
            Expression::MethodCall { object, method, .. } => {
                if sibling_methods.contains(method.as_str())
                    || crate::codegen::rust::expression_helpers::method_receiver_is_self_or_field(
                        object,
                    )
                    || matches!(&**object, Expression::Identifier { name, .. } if name == "Self")
                {
                    out.insert(method.clone());
                }
                Self::collect_impl_sibling_method_calls_in_expression(object, sibling_methods, out);
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if let Expression::FieldAccess { object, field, .. } = &**function {
                    if matches!(&**object, Expression::Identifier { name, .. } if name == "Self")
                        && sibling_methods.contains(field.as_str())
                    {
                        out.insert(field.clone());
                    }
                } else if let Expression::Identifier { name, .. } = &**function {
                    if let Some((_, method)) = name.rsplit_once("::") {
                        if name.starts_with("Self::") && sibling_methods.contains(method) {
                            out.insert(method.to_string());
                        }
                    }
                }
                Self::collect_impl_sibling_method_calls_in_expression(
                    function,
                    sibling_methods,
                    out,
                );
                for (_, arg) in arguments {
                    Self::collect_impl_sibling_method_calls_in_expression(
                        arg,
                        sibling_methods,
                        out,
                    );
                }
            }
            Expression::Binary { left, right, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(left, sibling_methods, out);
                Self::collect_impl_sibling_method_calls_in_expression(right, sibling_methods, out);
            }
            Expression::Unary { operand, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(
                    operand,
                    sibling_methods,
                    out,
                );
            }
            Expression::FieldAccess { object, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(object, sibling_methods, out);
            }
            Expression::Index { object, index, .. } => {
                Self::collect_impl_sibling_method_calls_in_expression(object, sibling_methods, out);
                Self::collect_impl_sibling_method_calls_in_expression(index, sibling_methods, out);
            }
            Expression::Block { statements, .. } => {
                Self::collect_impl_sibling_method_calls_in_body(
                    statements.as_slice(),
                    sibling_methods,
                    out,
                );
            }
            _ => {}
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The tail of a trait method's default body: a text literal is an owned `String` when the method returns `string`.
    fn trait_default_tail(&mut self, expr: &Expression<'ast>, return_type: &Option<Type>) -> String {
        let owned = super::string_utilities::return_type_expects_owned_string(return_type);
        let previous = self.coerce_string_literals_to_owned;
        self.coerce_string_literals_to_owned = owned || previous;
        let out = self.generate_expression(expr);
        self.coerce_string_literals_to_owned = previous;
        out
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// A struct this file declares (so a homonym import never shadows it); `generic` marks one with type parameters,
    /// whose literals are not typed as the bare name.
    pub(in crate::codegen::rust) fn note_declared_struct(&mut self, name: &str, generic: bool) {
        self.user_declared_struct_names.insert(name.to_string());
        if generic {
            self.generic_user_struct_names.insert(name.to_string());
        }
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The current `impl` block's type parameters and the bounds it declares itself (`impl<T: Eq> ..`, its `where`
    /// clause): what a method's inferred bounds are checked against. Overwritten at the next `impl`; read only while
    /// `current_impl_generic_type_params` is not empty, which is cleared when the block ends.
    fn note_impl_type_params(&mut self, impl_block: &ImplBlock<'_>) {
        self.current_impl_generic_type_params = codegen_helpers::impl_block_type_param_names(impl_block);
        self.current_impl_declared_bounds = impl_block
            .type_params
            .iter()
            .map(|p| (p.name.clone(), p.bounds.clone()))
            .chain(impl_block.where_clause.iter().cloned())
            .collect();
    }

    /// `#[..]` attributes for an impl block's decorators (Windjammer decorators mapped to Rust attributes).
    fn impl_decorator_attributes(&mut self, impl_block: &ImplBlock<'ast>) -> String {
        let mut output = String::new();
        for decorator in &impl_block.decorators {
            let rust_attr = self.map_decorator(&decorator.name);
            if decorator.arguments.is_empty() {
                output.push_str(&format!("#[{}]\n", rust_attr));
            } else {
                output.push_str(&format!("#[{}(", rust_attr));
                let args: Vec<String> = decorator
                    .arguments
                    .iter()
                    .map(|(key, expr)| {
                        format!("{} = {}", key, self.generate_expression_immut(expr))
                    })
                    .collect();
                output.push_str(&args.join(", "));
                output.push_str(")]\n");
            }
        }

        output
    }

    /// An operator impl (`impl Add for V`) that omits `type Output` takes the declared return type of its one
    /// operator method: the trait declares `Output` as that method's result, so the signature is the declaration.
    fn inferred_operator_output<'a>(impl_block: &'a ImplBlock<'ast>) -> Option<&'a Type> {
        impl_block
            .trait_name
            .as_deref()
            .filter(|t| crate::type_classification::is_consuming_operator_trait(t))
            .filter(|_| !impl_block.associated_types.iter().any(|a| crate::type_classification::is_operator_output_type(&a.name)))
            .and(match impl_block.functions.as_slice() {
                [only] => only.return_type.as_ref(),
                _ => None,
            })
    }

    /// `self.clone()` (written, or inserted where `self` is reused) clones `Self<T>`, whose derived `Clone` needs
    /// `T: Clone`: an impl whose parameters do not state it gets it, so the Rust output type-checks.
    fn add_clone_bound_for_self_clones(&self, output: &mut String, impl_block: &ImplBlock<'ast>, header_start: usize) {
        if !impl_block.type_params.is_empty() && output.contains("self.clone()") {
            let missing = |p: &crate::parser::TypeParam| !p.bounds.iter().any(|b| crate::type_classification::is_clone_bound(b));
            if impl_block.type_params.iter().any(missing) {
                let mut with_clone = impl_block.type_params.clone();
                for p in with_clone.iter_mut().filter(|p| missing(p)) {
                    p.bounds.push("Clone".to_string());
                }
                let (old_tp, new_tp) = (self.format_type_params(&impl_block.type_params), self.format_type_params(&with_clone));
                let header_end = output[header_start..].find(" {\n").map_or(header_start, |i| header_start + i);
                let header = output[header_start..header_end].replacen(&old_tp, &new_tp, 1);
                output.replace_range(header_start..header_end, &header);
            }
        }
    }
}

#[cfg(test)]
#[path = "enum_copy_registry_tests.rs"]
mod enum_copy_registry_tests;
