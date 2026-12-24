//! Which type a receiver's name denotes: a type the program declares (in this file, or in a crate module this file
//! `use`s) or the std type of that name. A user `struct Map` is not the std `Map`, so its methods get no map handling.
//! The decision reads the receiver's declaration in scope, never a crate-wide set of names: another module's `Map`
//! that this file does not import is not this file's `Map`.

use super::CodeGenerator;
use crate::parser::{Item, Program, Type};
use crate::type_inference::struct_field_registry as registry;
use std::collections::HashMap;

/// Path roots that name Rust's / the runtime's own types, never a declaration of this program.
const STD_ROOTS: [&str; 4] = ["std", "core", "alloc", "windjammer_runtime"];

impl<'ast> CodeGenerator<'ast> {
    /// The types in scope of this file's receivers: those it declares, and those it imports from crate modules.
    pub(super) fn collect_declared_type_scope(&mut self, program: &Program<'_>) {
        for item in &program.items {
            match item {
                Item::Struct { decl: s, .. } => {
                    self.note_declared_struct(&s.name, !s.type_params.is_empty());
                }
                Item::Enum { decl: e, .. } => {
                    self.user_declared_struct_names.insert(e.name.clone());
                }
                _ => {}
            }
        }
        self.collect_imported_crate_types(program);
    }

    /// Names this file binds to a declaration in another module of the crate (`use crate::a::Map`, `use a::{Map}`,
    /// `use crate::a::*`), with the declaration's qualified key. Resolved against the declarations the compiler
    /// registered (`struct_field_types`), so a `use` of a std or dependency type, or of something that is not a type,
    /// binds nothing.
    fn collect_imported_crate_types(&mut self, program: &Program<'_>) {
        let current: Vec<String> = self
            .current_caller_module_path()
            .map(|p| p.split("::").map(str::to_string).collect())
            .unwrap_or_default();
        let mut found: HashMap<String, String> = HashMap::new();
        for item in &program.items {
            let Item::Use { path, alias, .. } = item else {
                continue;
            };
            let Some(head) = path.first().map(|h| h.split("::").next().unwrap_or(h)) else {
                continue;
            };
            if STD_ROOTS.contains(&head) || self.idiom.dependency_crates.contains(head) {
                continue;
            }
            let (sft, defining) = (&self.struct_field_types, &self.type_defining_modules);
            if path.len() == 1 && path[0].contains("::{") {
                registry::register_braced_use_imports(
                    &path[0], &current, sft, defining, &mut found,
                );
            } else if path.last().is_some_and(|l| l == "*") {
                registry::expand_glob_import(
                    path,
                    &current,
                    sft,
                    defining,
                    &HashMap::new(),
                    &mut found,
                );
            } else if path.len() >= 2 {
                if let Some(key) =
                    registry::resolve_use_path_to_qualified_key(path, &current, sft, defining)
                {
                    found.insert(
                        alias
                            .clone()
                            .unwrap_or_else(|| path.last().cloned().unwrap_or_default()),
                        key,
                    );
                }
            }
        }
        self.idiom.imported_crate_types = found;
    }

    /// `ret`, the declared result of the function a call writes as `callee`, as the declaring module means it: the
    /// `Pair` of `geo::make_own` is geo's, whatever `Pair` this file imports.
    pub(super) fn result_as_declared(&self, callee: &str, ret: &Type) -> Type {
        let Some(scopes) = self.type_scopes() else { return ret.clone() };
        let path = crate::parser::use_imports::through_imports(&self.imported_fn_names, callee);
        scopes.as_declared_from(&self.current_module_path, path.as_deref().unwrap_or(callee), ret.clone())
    }

    /// `ret`, the declared result of a method of the type `owner`, as the module that declares the type means it.
    pub(super) fn method_result_as_declared(&self, owner: &str, ret: &Type) -> Type {
        let Some(scopes) = self.type_scopes() else { return ret.clone() };
        let path = crate::parser::use_imports::type_through_imports(&self.imported_fn_names, owner);
        match scopes.module_of_type(path.as_deref().unwrap_or(owner)) {
            Some(module) => scopes.as_declared_in(module, ret.clone()),
            None => ret.clone(),
        }
    }

    /// The fields of the struct that `written` names inside the inline module the current function stands in
    /// (`mod wide { .. }`), where the file's own imports are not in scope.
    pub(super) fn fields_in_own_module(&self, written: &str) -> Option<&std::collections::HashMap<String, Type>> {
        let module = Some(&self.current_module_path).filter(|m| !m.is_empty())?;
        self.struct_field_types.get(&format!("{}::{written}", module.join("::")))
    }

    /// `written`, the path of a type (`g::Pair` after `use geo as g`), as the path of its declaration.
    pub(super) fn declared_type_path(&self, written: String) -> String {
        let imported = written.contains("::").then(|| crate::parser::use_imports::type_through_imports(&self.imported_fn_names, &written));
        imported.flatten().unwrap_or(written)
    }

    fn type_scopes(&self) -> Option<&crate::analyzer::TypeScopes> {
        self.signature_registry.type_scopes().or_else(|| self.global_signature_registry.as_ref()?.type_scopes())
    }

    /// Does `written` (a receiver type as written: generics ignored, `::` or `.` paths) denote a type the program
    /// declares? An unqualified name does when this file declares it or `use`s it from a crate module; a qualified
    /// path does when it resolves to a crate declaration (never for `std::..`, whatever this file declares).
    pub(crate) fn is_unit_declared_type(&self, written: &str) -> bool {
        let base = written
            .split('<')
            .next()
            .unwrap_or(written)
            .replace('.', "::");
        let segs: Vec<&str> = base.split("::").filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            [] => false,
            [name] => {
                self.user_declared_struct_names.contains(*name)
                    || self.idiom.imported_crate_types.contains_key(*name)
            }
            [head, ..]
                if STD_ROOTS.contains(head) || self.idiom.dependency_crates.contains(*head) =>
            {
                false
            }
            _ => {
                let path: Vec<String> = segs.iter().map(|s| s.to_string()).collect();
                let current: Vec<String> = self
                    .current_caller_module_path()
                    .map(|p| p.split("::").map(str::to_string).collect())
                    .unwrap_or_default();
                registry::resolve_use_path_to_qualified_key(
                    &path,
                    &current,
                    &self.struct_field_types,
                    &self.type_defining_modules,
                )
                .is_some()
            }
        }
    }

    /// Is the receiver a std map, a std set, or a Deref wrapper of one (`MutexGuard<..>`)? Their key lookups borrow
    /// the key; a type the program declares under one of those names is none of them.
    pub(crate) fn is_std_map_like_receiver(&self, receiver_type: &str) -> bool {
        self.is_std_map_receiver(receiver_type)
            || crate::type_classification::is_set_type_name(receiver_type)
            || crate::codegen::rust::stdlib_method_traits::is_map_deref_wrapper_type_name(
                receiver_type,
            )
    }

    /// Is the receiver a std map: named like one, and not a type the program declares under that name?
    pub(crate) fn is_std_map_receiver(&self, receiver_type: &str) -> bool {
        crate::type_classification::is_map_type_name(receiver_type)
            && !self.is_unit_declared_type(receiver_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::SignatureRegistry;
    use crate::CompilationTarget;

    fn generator() -> CodeGenerator<'static> {
        CodeGenerator::new(SignatureRegistry::new(), CompilationTarget::Rust)
    }

    #[test]
    fn a_map_nothing_declares_is_the_std_map() {
        let g = generator();
        assert!(g.is_std_map_receiver("Map"));
        assert!(g.is_std_map_receiver("Map<string, i32>"));
        assert!(g.is_std_map_receiver("std::map::Map<string, i32>"));
        assert!(g.is_std_map_receiver("HashMap"));
        assert!(!g.is_std_map_receiver("Vec"));
    }

    #[test]
    fn a_map_the_file_declares_is_the_users_type_but_the_std_path_is_not() {
        let mut g = generator();
        g.user_declared_struct_names.insert("Map".to_string());
        assert!(g.is_unit_declared_type("Map") && g.is_unit_declared_type("Map<i32, i32>"));
        assert!(!g.is_std_map_receiver("Map"));
        assert!(
            g.is_std_map_receiver("std::map::Map<i32, i32>"),
            "a std path is the std type"
        );
        assert!(g.is_std_map_receiver("HashMap"));
    }

    #[test]
    fn a_map_imported_from_a_crate_module_is_the_users_type() {
        let mut g = generator();
        g.idiom
            .imported_crate_types
            .insert("Map".to_string(), "a::Map".to_string());
        assert!(g.is_unit_declared_type("Map") && !g.is_std_map_receiver("Map<i32, i32>"));
        assert!(g.is_std_map_receiver("std::map::Map"));
    }

    #[test]
    fn a_qualified_path_is_resolved_to_its_declaration() {
        let mut g = generator();
        g.struct_field_types
            .insert("a::Map".to_string(), Default::default());
        assert!(
            g.is_unit_declared_type("a::Map") && g.is_unit_declared_type("crate::a::Map<i32, i32>")
        );
        assert!(
            !g.is_unit_declared_type("b::Map"),
            "another module's Map is not a::Map"
        );
        assert!(
            !g.is_unit_declared_type("Map"),
            "an unimported module's Map is not in scope"
        );
    }

    #[test]
    fn map_like_receivers_are_std_maps_sets_and_map_wrappers_only() {
        let mut g = generator();
        assert!(g.is_std_map_like_receiver("Map") && g.is_std_map_like_receiver("HashSet"));
        assert!(g.is_std_map_like_receiver("MutexGuard") && !g.is_std_map_like_receiver("Vec"));
        g.user_declared_struct_names.insert("Map".to_string());
        assert!(
            !g.is_std_map_like_receiver("Map"),
            "a declared `Map` is none of them"
        );
        assert!(g.is_std_map_like_receiver("HashSet"));
    }

    #[test]
    fn the_key_method_check_skips_a_declared_receiver() {
        let mut g = generator();
        g.signature_registry = SignatureRegistry::stdlib().clone();
        assert!(g.is_std_map_key_method("get", Some("HashMap")));
        g.user_declared_struct_names.insert("HashMap".to_string());
        assert!(!g.is_std_map_key_method("get", Some("HashMap")));
    }
}
