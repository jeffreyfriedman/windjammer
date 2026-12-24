//! Rust crate signature surfaces (ADR-0026) as crate metadata for the build.
//!
//! A surface (`rust/<crate>.wji`) is turned into the `metadata.json` format path dependencies publish, written
//! under `<project>/.wj-cache/rust-surfaces/<crate>/`, and added to the build's external-metadata paths. Every
//! build mode (single file, multipass library, module compiler) already reads those paths, so the ownership
//! pipeline sees the crate's functions under `crate::fn` and call sites borrow what the crate borrows.
//!
//! Passing convention: `string` parameters are borrowed (Rust `&str`); everything else as declared.

use crate::metadata::{CrateMetadata, FunctionSignature, ModuleMetadata};
use crate::package::rust_surface::{self, Surface};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Directory (under the project's `.wj-cache/`) holding the generated metadata.
const CACHE_SUBDIR: &str = "rust-surfaces";

fn is_text(t: &crate::parser::Type) -> bool {
    crate::codegen::rust::types::is_windjammer_text_type(t)
}

/// How a surface parameter is passed: `(value type, ownership, Rust formal is a shared reference)`.
/// `string` is `&str`; `&T` / `&mut T` (generated for Rust `&T`, `&[T]`, `&mut T`) borrow a `T`.
fn passing<'a>(p: &'a crate::parser::Parameter<'_>) -> (&'a crate::parser::Type, &'static str, bool) {
    use crate::parser::Type;
    let t = &p.type_;
    // `@owned s: string` is Rust `String` by value: the call site hands over an owned `String`.
    if is_text(t) && p.has_decorator("owned") {
        return (t, "Owned", false);
    }
    match t {
        Type::Reference(inner) => (inner, "Borrowed", true),
        Type::MutableReference(inner) => (inner, "MutBorrowed", false),
        _ if is_text(t) => (t, "Borrowed", true),
        _ => (t, "Owned", false),
    }
}

/// The metadata that describes `surface` to the ownership pipeline: free functions under their name (those of a module
/// under `crate::module::name`), and the methods of opaque crate types (ADR-0031) under `Type::method`, as path dependencies publish theirs.
pub(crate) fn surface_metadata(surface: &Surface) -> CrateMetadata {
    let mut meta = CrateMetadata::new();
    add_surface(&mut meta, surface, "");
    meta
}

/// Add `surface`'s functions to `meta`, each key prefixed with `prefix` (`"shout_ffi::"` for a module of the package).
fn add_surface(meta: &mut CrateMetadata, surface: &Surface, prefix: &str) {
    let methods = surface.methods.iter().map(|(t, f)| (Some(t.as_str()), format!("{t}::{}", f.name), *f));
    let all = surface.free_fns().map(|(path, f)| (None, path.to_string(), f)).chain(methods);
    for (ty, path, f) in all {
        let passed: Vec<_> = f.parameters.iter().filter(|p| p.name != "self").map(|p| passing(p)).collect();
        let sig = FunctionSignature {
            params: passed.iter().map(|(t, _, _)| ModuleMetadata::serialize_type(t)).collect(),
            formal_params: Vec::new(),
            return_type: f.return_type.as_ref().map(ModuleMetadata::serialize_type),
            is_associated: ty.is_some(),
            parent_type: ty.map(str::to_string),
            param_ownership: passed.iter().map(|(_, o, _)| o.to_string()).collect(),
            emitted_rust_ref_params: Some(passed.iter().map(|(_, _, r)| *r).collect()),
            string_ref_string_formal_params: None,
            forwarding_borrow_params: None,
            has_self_receiver: f.parameters.first().is_some_and(|p| p.name == "self"),
            is_extern: false,
            is_trait_method: false,
        };
        // a function of a module is keyed by its whole path: `deep::low` alone can be the program's own
        let scope = if prefix.is_empty() && ty.is_none() && path.contains("::") { format!("{}::", surface.crate_name) } else { prefix.to_string() };
        meta.functions.insert(format!("{scope}{path}"), sig);
    }
}

/// Crate key of the package's own Rust half in the build's external metadata.
const OWN_HALF: &str = "own_rust_half";

/// The package's own Rust modules (`crate::<module>::f`, hand-written Rust the library includes) as crate metadata,
/// so call sites in `.wj` borrow or own what those functions take, as they do for a dependency's surface.
fn own_half_metadata(root: &Path) -> Option<CrateMetadata> {
    let mut meta = CrateMetadata::new();
    for (module, surface) in crate::package::own_rust::own_rust_surfaces(root) {
        add_surface(&mut meta, &surface, &format!("{module}::"));
    }
    (!meta.functions.is_empty()).then_some(meta)
}

/// Write the metadata of every surface of the project that contains `build_path` and return
/// `crate -> metadata dir`. No manifest or no surfaces: empty. Unchanged files are not rewritten.
pub(crate) fn surface_metadata_paths(build_path: &Path) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let Some(root) = crate::module_system::project::find_manifest_dir(build_path) else { return out };
    let crates = rust_surface::load(&root);
    let all = crates.surfaces.iter().map(|s| (s.crate_name.clone(), surface_metadata(s))).chain(own_half_metadata(&root).map(|m| (OWN_HALF.to_string(), m)));
    for (name, meta) in all {
        let dir = root.join(".wj-cache").join(CACHE_SUBDIR).join(&name);
        let Ok(json) = serde_json::to_string_pretty(&meta) else { continue };
        let file = dir.join("metadata.json");
        if std::fs::read_to_string(&file).ok().as_deref() != Some(json.as_str())
            && (std::fs::create_dir_all(&dir).is_err() || std::fs::write(&file, &json).is_err())
        {
            continue;
        }
        out.insert(name, dir);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_borrowed_and_types_round_trip() {
        let s = rust_surface::parse_surface(
            "demo",
            PathBuf::from("rust/demo.wji"),
            "pub fn f(a: string, n: usize, x: f64) -> usize\npub fn g()\n".to_string(),
        );
        let m = surface_metadata(&s);
        let f = &m.functions["f"];
        assert_eq!(f.param_ownership, ["Borrowed", "Owned", "Owned"]);
        assert_eq!(f.emitted_rust_ref_params, Some(vec![true, false, false]));
        let back = crate::metadata::try_analyzer_signature_from_metadata("f", f).expect("metadata must load");
        assert_eq!(back.param_types.len(), 3);
        assert_eq!(back.return_type, Some(crate::parser::Type::Custom("usize".into())));
        assert!(m.functions["g"].params.is_empty() && m.functions["g"].return_type.is_none());
    }

    #[test]
    fn a_function_of_a_module_is_keyed_by_its_whole_path() {
        let s = rust_surface::parse_surface("demo", PathBuf::from("rust/demo.wji"), "pub fn f()\npub mod deep {\n    pub fn low(s: string)\n}\n".to_string());
        let m = surface_metadata(&s);
        assert_eq!(m.functions["demo::deep::low"].param_ownership, ["Borrowed"]);
        assert!(m.functions.contains_key("f") && !m.functions.contains_key("deep::low"));
    }

    #[test]
    fn references_borrow_the_value_type() {
        let s = rust_surface::parse_surface(
            "demo",
            PathBuf::from("rust/demo.wji"),
            "pub fn f(a: &Vec<u8>, b: &mut Vec<i64>, c: Vec<string>)\n".to_string(),
        );
        let f = &surface_metadata(&s).functions["f"];
        assert_eq!(f.param_ownership, ["Borrowed", "MutBorrowed", "Owned"]);
        assert_eq!(f.emitted_rust_ref_params, Some(vec![true, false, false]));
        assert!(!f.params[0].contains('&') && !f.params[1].contains('&'), "{:?}", f.params);
    }
}
