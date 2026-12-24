//! `pub use dep::item`: a crate's `metadata.json` carries the entries of what it re-exports from its dependencies.
//!
//! A dependent reads signatures from the metadata of the crates it names in `wj.toml` only. An item an umbrella
//! crate re-exports (`pub use base::total`) is imported as `umbrella::total`, so its entry (formal types, ownership,
//! emitted `&` formals) must be in `umbrella`'s metadata, exactly as written in `base`'s. Carrying is transitive: a
//! dependency's metadata already holds what it re-exports itself.
//!
//! What is carried for `pub use dep::…::Name` (decided from `dep`'s metadata entries, never from the name's shape):
//! the function `Name`; the type `Name` (struct fields, tuple-variant payloads, its `Name::method` entries, including
//! a trait's methods, Copy and `Serialize` facts); the constant `Name`. `pub use dep::*` carries every entry.
//! `pub use dep::module::*` carries nothing: metadata does not record which module declares an item.
//! An entry the crate declares itself always wins over a carried one.

use super::CrateMetadata;
use std::collections::HashMap;
use std::path::PathBuf;

/// What one `pub use` of a dependency item names.
enum Carried {
    /// `pub use dep::…::Name` / `… as Alias`
    Item { name: String, alias: String },
    /// `pub use dep::*`
    Everything,
}

fn public_dependency_uses(program: &crate::parser::Program, external: &HashMap<String, PathBuf>) -> Vec<(String, Carried)> {
    let mut out = Vec::new();
    for item in &program.items {
        let crate::parser::Item::Use { path, alias, is_pub: true, .. } = item else { continue };
        for segments in crate::type_inference::expand_use_group(path) {
            let segments: Vec<&str> = segments.iter().flat_map(|s| s.split("::")).filter(|s| !s.is_empty()).collect();
            let Some((dep, rest)) = segments.split_first() else { continue };
            if !external.contains_key(*dep) {
                continue;
            }
            match rest {
                ["*"] => out.push((dep.to_string(), Carried::Everything)),
                [.., "*"] | [] => {}
                [.., name] => out.push((dep.to_string(), Carried::Item { name: name.to_string(), alias: alias.clone().unwrap_or_else(|| name.to_string()) })),
            }
        }
    }
    out
}

fn load(external: &HashMap<String, PathBuf>, dep: &str) -> Option<CrateMetadata> {
    let path = super::resolve_metadata_json_path(external.get(dep)?)?;
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Add to `meta` the entries of every dependency item the crate's `programs` re-export with `pub use`.
/// `external` maps a dependency's crate key to its metadata root.
pub fn carry_reexports(meta: &mut CrateMetadata, programs: &[crate::parser::Program], external: &HashMap<String, PathBuf>) {
    let mut loaded: HashMap<String, Option<CrateMetadata>> = HashMap::new();
    let mut serde: Vec<String> = meta.serde_types.clone().unwrap_or_default();
    let mut declared: Vec<String> = meta.declared_types.clone().unwrap_or_default();
    for program in programs {
        for (dep, carried) in public_dependency_uses(program, external) {
            let Some(from) = loaded.entry(dep.clone()).or_insert_with(|| load(external, &dep)).as_ref() else { continue };
            let (name, alias) = match &carried {
                Carried::Item { name, alias } => (Some(name.as_str()), alias.as_str()),
                Carried::Everything => (None, ""),
            };
            // `Name` itself, or a member of the type `Name` (`Name::method`, `Name::Variant`).
            let is_item = |key: &str| name.is_none_or(|n| key == n);
            let of_item = |key: &str| name.is_none_or(|n| key == n || key.split_once("::").is_some_and(|(owner, _)| owner == n));
            for (key, sig) in &from.functions {
                if !of_item(key) {
                    continue;
                }
                // A renamed function is imported under its new name; a type keeps its declared name in every signature.
                let key = if name == Some(key.as_str()) { alias.to_string() } else { key.clone() };
                meta.functions.entry(key).or_insert_with(|| sig.clone());
            }
            for (key, fields) in from.structs.iter().filter(|(k, _)| is_item(k)) {
                meta.structs.entry(key.clone()).or_insert_with(|| fields.clone());
            }
            for (key, payloads) in from.variant_payloads.iter().filter(|(k, _)| of_item(k)) {
                meta.variant_payloads.entry(key.clone()).or_insert_with(|| payloads.clone());
            }
            for (key, ty) in from.consts.iter().filter(|(k, _)| is_item(k)) {
                meta.consts.entry(key.clone()).or_insert_with(|| ty.clone());
            }
            for (theirs, ours) in [(&from.copy_structs, &mut meta.copy_structs), (&from.string_consts, &mut meta.string_consts)] {
                ours.extend(theirs.iter().filter(|k| is_item(k) && !ours.contains(k)).cloned().collect::<Vec<_>>());
            }
            serde.extend(from.serde_types.iter().flatten().filter(|k| is_item(k)).cloned());
            declared.extend(from.declared_types.iter().flatten().filter(|k| is_item(k)).cloned());
        }
    }
    meta.copy_structs.sort();
    meta.copy_structs.dedup();
    meta.string_consts.sort();
    meta.string_consts.dedup();
    if !serde.is_empty() {
        serde.sort();
        serde.dedup();
        meta.serde_types = Some(serde);
    }
    if !declared.is_empty() {
        declared.sort();
        declared.dedup();
        meta.declared_types = Some(declared);
    }
}
