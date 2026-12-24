//! The functions a file's `use vs::deep::*` brings in from a module of a crate dependency, by the crate's declarations.
//! Functions of the crate root (`use vs::*`) are registered under their bare names and need no table.

use std::collections::{HashMap, HashSet};

use super::CodeGenerator;
use crate::analyzer::SignatureRegistry;
use crate::parser::ast::core::Item;
use crate::parser::Program;

/// Bare name -> registry key (`low` -> `vs::deep::low`) for each function the globs of `program` name. `crates` are the
/// package's dependencies. A function of the file itself wins over a glob; a name of two globs names neither.
pub(crate) fn functions_of_crate_globs(program: &Program<'_>, crates: &HashSet<String>, registries: &[&SignatureRegistry]) -> HashMap<String, String> {
    let mut found: HashMap<String, String> = HashMap::new();
    let mut disputed: HashSet<String> = HashSet::new();
    for item in &program.items {
        let Item::Use { path, .. } = item else { continue };
        let [krate, .., _, last] = path.as_slice() else { continue };
        if last != "*" || !crates.contains(krate) {
            continue;
        }
        let module = format!("{}::", path[..path.len() - 1].join("::"));
        for registry in registries {
            for key in registry.keys_below(&module) {
                let name = &key[module.len()..];
                if !name.contains("::") && found.insert(name.to_string(), key.to_string()).is_some_and(|other| other != key) {
                    disputed.insert(name.to_string());
                }
            }
        }
    }
    let own = program.items.iter().filter_map(|item| match item {
        Item::Function { decl, .. } => Some(decl.name.as_str()),
        _ => None,
    });
    let own: HashSet<&str> = own.collect();
    found.retain(|name, _| !own.contains(name.as_str()) && !disputed.contains(name));
    found
}

impl CodeGenerator<'_> {
    /// Name the functions of the program's crate globs as its imports by name are; those come first.
    pub(super) fn import_functions_of_crate_globs(&mut self, program: &Program<'_>) {
        let registries: Vec<&SignatureRegistry> = std::iter::once(&self.signature_registry).chain(self.global_signature_registry.as_deref()).collect();
        for (name, key) in functions_of_crate_globs(program, &self.idiom.dependency_crates, &registries) {
            self.import_fn_alias_map.entry(name).or_insert(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_names_the_functions_of_its_module_only() {
        let src = "use vs::deep::*\nuse vs::flat::*\nuse here::deep::*\nfn own() {}\nfn main() {}\n";
        let mut lexer = crate::lexer::Lexer::new(src);
        let tokens = lexer.tokenize_with_locations();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut registry = SignatureRegistry::empty();
        for key in ["vs::deep::low", "vs::deep::own", "vs::deep::er::six", "vs::deep::two", "vs::flat::two", "vs::root", "here::deep::local"] {
            registry.add_function(key.to_string(), crate::analyzer::FunctionSignature::default());
        }
        let found = functions_of_crate_globs(&program, &HashSet::from(["vs".to_string()]), &[&registry]);
        assert_eq!(found, HashMap::from([("low".to_string(), "vs::deep::low".to_string())]));
    }
}
