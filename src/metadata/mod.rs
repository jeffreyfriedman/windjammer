/// Metadata System for Cross-Module Type Inference
///
/// Enables type inference across file boundaries by emitting and loading
/// function signatures, struct fields, and trait implementations.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub mod build_sidecars;
mod crate_metadata;
mod projectless_key;
pub use projectless_key::{program_key as projectless_program_key, set_program_entry};
pub mod legacy_sidecars;
mod function_metadata;
mod generated_rust_signatures;
mod signature_filters;
mod type_metadata;
pub mod type_derives;
pub mod extension_traits;

pub use signature_filters::{
    drop_dependency_signatures_for_local_types, signature_targets_local_struct,
    struct_name_from_method_key,
};

pub use crate_metadata::{
    collect_const_types, collect_string_const_names, collect_variant_payloads, load_const_types_from_metadata, find_project_root, global_meta_cache_dir,
    load_function_signatures_from_metadata,
    load_merged_external_function_signatures, load_merged_external_struct_fields,
    load_string_const_names, load_struct_field_types_from_file, meta_cache_path, meta_cache_root, peer_meta_entries,
    resolve_metadata_json_path, CrateMetadata,
};
pub use function_metadata::{
    default_skeleton_param_ownership_from_types, metadata_function_sig_from_analyzer,
    stamp_trait_method_flag, try_analyzer_signature_from_metadata, FunctionSignature,
};
pub use type_metadata::infer_copy_from_metadata_structs_pub;

mod sidecar_policy;
mod reexports;
pub use reexports::carry_reexports;
pub mod scan_stats;
mod sorted_serde;

/// Metadata for a single Windjammer module
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleMetadata {
    /// Module path (e.g., "math::vec3")
    pub module_path: String,

    /// Function signatures: name → (param_types, return_type)
    #[serde(serialize_with = "sorted_serde::sorted_map")]
    pub functions: HashMap<String, FunctionSignature>,

    /// Struct field types: struct_name → field_name → Type
    #[serde(serialize_with = "sorted_serde::sorted_nested_map")]
    pub structs: HashMap<String, HashMap<String, String>>, // String = serialized Type

    /// Trait implementations: trait_name → methods
    ///
    /// `stdlib_meta/*.wj.meta` omits this field; default keeps those files loadable.
    #[serde(default, serialize_with = "sorted_serde::sorted_map")]
    pub trait_impls: HashMap<String, Vec<String>>,

    /// Structs that implement Copy (enables cross-file Copy detection)
    #[serde(default)]
    pub copy_structs: Vec<String>,

    /// Structs that explicitly opted out of Copy via @derive() without Copy.
    /// Prevents metadata inference from falsely marking them as Copy.
    #[serde(default)]
    pub non_copy_structs: Vec<String>,

    /// Version for compatibility checking (`stdlib_meta` may omit this).
    #[serde(default)]
    pub version: String,

    /// Content + compiler fingerprint for incremental analysis cache validation.
    #[serde(default)]
    pub analysis_fingerprint: Option<AnalysisFingerprint>,
}

/// Fingerprint stored in `.wj.meta` to skip re-analysis when source unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnalysisFingerprint {
    pub content_hash: u64,
    pub compiler_version: String,
    pub dep_metadata_epoch: u64,
    /// Hash of generated `.rs` at last successful codegen (see build_fingerprint).
    #[serde(default)]
    pub output_hash: u64,
}

impl ModuleMetadata {
    pub fn new(module_path: String) -> Self {
        ModuleMetadata {
            module_path,
            functions: HashMap::new(),
            structs: HashMap::new(),
            trait_impls: HashMap::new(),
            copy_structs: Vec::new(),
            non_copy_structs: Vec::new(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            analysis_fingerprint: None,
        }
    }
}

/// Recursively load `*.wj.meta` under `root` and merge function signatures into the registry.
/// Also collects Copy struct names from metadata for cross-file Copy detection.
/// Searches both `root` (legacy colocated meta) and the `.wj-cache/` sibling directory.
pub fn merge_wj_meta_signatures_from_dir(
    root: &Path,
    cache_root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
) {
    merge_wj_meta_signatures_from_dir_reaching(root, cache_root, None, registry);
}

/// [`merge_wj_meta_signatures_from_dir`] for a build that compiles every source of `root`'s crate (the library
/// multipass build).
///
/// Invariant: a signature of a function this build compiles from source is decided by this build's analysis, never
/// read back from an earlier build's output. The crate's own project-root `metadata.json` is such an output (written
/// by an older compiler, or committed with the sources), so it is not merged: merged last and as "authoritative", a
/// stale entry (`is_in_sight_cone(&self, npc_pos: &Vec3, ..)` from an older compiler) became the call-site contract
/// while the definition was emitted from the converged analysis (`npc_pos: Vec3`), and calls borrowed a by-value
/// formal (E0308). Nor are the cached `.wj.meta` sidecars of the files analyzed again (`unwritten`): only those of the
/// files this build leaves as they are, when current (`wj_meta_is_current`).
pub fn merge_wj_meta_signatures_for_crate_build(
    root: &Path,
    cache_root: &Path,
    unwritten: &build_sidecars::Unwritten,
    registry: &mut crate::analyzer::SignatureRegistry,
) {
    merge_sidecars(root, sidecar_policy::PeerScope::new(root, None, cache_root).without(unwritten), cache_root, registry, true);
}

/// [`merge_wj_meta_signatures_from_dir`] for a build that reaches only the modules its sources name (only peers it
/// reaches, closed over their own `use` / `mod` declarations, and whose sources still hold the text they were
/// written for): `uses` are the
/// path segments of the current file's `use` / `mod` declarations. Peer sidecars of modules the build does not reach
/// (directly or through the reached modules' own `use` declarations) are ignored. `None`: every current peer.
/// `cache_root` is the shared cache root (`CompilerConfig::cache_root`); manifest-less trees cache under it.
pub fn merge_wj_meta_signatures_from_dir_reaching(
    root: &Path,
    cache_root: &Path,
    uses: Option<std::collections::BTreeSet<String>>,
    registry: &mut crate::analyzer::SignatureRegistry,
) {
    merge_sidecars(root, sidecar_policy::PeerScope::new(root, uses, cache_root), cache_root, registry, false);
}

/// The merge behind [`merge_wj_meta_signatures_from_dir_reaching`] and [`merge_wj_meta_signatures_for_crate_build`]
/// (`compiles_own_crate`: the build compiles every source of `root`'s crate).
fn merge_sidecars(
    root: &Path,
    scope: sidecar_policy::PeerScope,
    cache_root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
    compiles_own_crate: bool,
) {
    let prev = PEER_SCOPE.with(|c| c.replace(Some(scope)));
    let mut copy_structs = Vec::new();
    let mut all_struct_fields = HashMap::new();
    for meta in crate_metadata::cache_merge_roots(root, cache_root) {
        merge_wj_meta_signatures_from_dir_inner(
            &meta,
            Some(cache_root),
            registry,
            &mut copy_structs,
            &mut all_struct_fields,
        );
    }
    merge_wj_meta_signatures_from_dir_inner(
        root,
        Some(cache_root),
        registry,
        &mut copy_structs,
        &mut all_struct_fields,
    );
    if !compiles_own_crate || !project_root_metadata_is_own_output(root) {
        load_project_root_metadata(root, registry, &mut copy_structs, &mut all_struct_fields);
    }
    type_metadata::infer_copy_from_metadata_structs(&all_struct_fields, &mut copy_structs);
    PEER_SCOPE.with(|c| *c.borrow_mut() = prev);
}

/// Whether the project-root `metadata.json` above `root` describes the crate whose tree `root` is (`root` is the
/// project root or its `src/`): then it is an earlier build's output for the very sources being compiled.
fn project_root_metadata_is_own_output(root: &Path) -> bool {
    let Some(project_root) = crate_metadata::find_project_root(root) else { return false };
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    same(root, &project_root) || same(root, &project_root.join("src"))
}

/// The cached sidecar `candidate` (a path relative to the cache of `source_root`'s project, or `./.wj-cache` without
/// one) when it is current (fingerprinted by this compiler, its source unchanged since): the read used by callers
/// that look a module's entry up directly. `cache_root` is the shared cache root (given with `source_root`).
pub fn read_current_cached_meta(source_root: Option<(&Path, &Path)>, candidate: &Path) -> Option<ModuleMetadata> {
    let path = match source_root {
        Some((root, cache_root)) => crate_metadata::cached_meta_path(root, candidate, cache_root),
        None => PathBuf::from(".wj-cache").join(candidate),
    };
    let meta: ModuleMetadata = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let scoped = PEER_SCOPE.with(|c| c.borrow().is_none()) && source_root.is_some();
    if scoped {
        let (root, cache_root) = source_root?;
        let scope = sidecar_policy::PeerScope::new(root, None, cache_root);
        PEER_SCOPE.with(|c| *c.borrow_mut() = Some(scope));
    }
    let current = wj_meta_is_current(&path, source_root.map(|(_, cache_root)| cache_root), &meta);
    if scoped {
        PEER_SCOPE.with(|c| *c.borrow_mut() = None);
    }
    current.then_some(meta)
}

/// Run `f` (metadata merges for the build of `program`, whose sources live under `source_root`) reading only the peer
/// sidecars that build reaches: modules named by `program`'s `use` / `mod` declarations, closed over the reached peers'.
pub fn with_peers_reached_by<R>(
    source_root: &Path,
    cache_root: &Path,
    program: &crate::parser::Program,
    f: impl FnOnce() -> R,
) -> R {
    within_scope(sidecar_policy::PeerScope::new(source_root, Some(use_segments(program)), cache_root), f).0
}

/// The peer metadata a single-file build of `file` reads (`roots`: its directory, then the metadata roots above):
/// its own previous entry excluded, and only current peers it reaches, so an unrelated or stale cache entry never
/// changes the output. `unwritten` are the sidecars this build has yet to write. Answers what it read.
pub fn merge_reached_peers_of_file(
    file: &Path,
    cache_root: &Path,
    roots: &[&Path],
    program: &crate::parser::Program,
    unwritten: &build_sidecars::Unwritten,
    registry: &mut crate::analyzer::SignatureRegistry,
    analyzer: &mut crate::analyzer::Analyzer,
) -> build_sidecars::PeerFacts {
    let dir = file.parent().unwrap_or(Path::new("."));
    let mut scope = sidecar_policy::PeerScope::new(dir, Some(use_segments(program)), cache_root).without(unwritten);
    scope.facts = Some(build_sidecars::PeerFacts::new());
    let ((), scope) = with_own_meta_excluded(file, cache_root, || {
        within_scope(scope, || merge_wj_meta_signatures_and_copy_structs_multi(roots, cache_root, registry, analyzer))
    });
    scope.and_then(|s| s.facts).unwrap_or_default()
}

/// Run `f` reading the peer sidecars `scope` allows, and answer the scope with what `f` left in it.
fn within_scope<R>(scope: sidecar_policy::PeerScope, f: impl FnOnce() -> R) -> (R, Option<sidecar_policy::PeerScope>) {
    let prev = PEER_SCOPE.with(|c| c.replace(Some(scope)));
    let out = f();
    (out, PEER_SCOPE.with(|c| c.replace(prev)))
}

/// The identifiers a file's `use` and `mod` declarations name (`use crate::geo::shapes::{Circle}` names `crate`, `geo`,
/// `shapes`, `Circle`): the seed of peer reachability.
pub fn use_segments(program: &crate::parser::Program) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for item in &program.items {
        match item {
            crate::parser::Item::Use { path, .. } => {
                for seg in path {
                    sidecar_policy::identifiers(seg, &mut out);
                }
            }
            crate::parser::Item::Mod { name, .. } => {
                out.insert(name.clone());
            }
            _ => {}
        }
    }
    out
}

/// Same as `merge_wj_meta_signatures_from_dir` but also populates the analyzer with Copy struct info.
#[cfg(test)]
pub fn merge_wj_meta_signatures_and_copy_structs(
    root: &Path,
    cache_root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
    analyzer: &mut crate::analyzer::Analyzer,
) {
    let mut copy_structs = Vec::new();
    let mut all_struct_fields: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for meta in crate_metadata::cache_merge_roots(root, cache_root) {
        merge_wj_meta_signatures_from_dir_inner(
            &meta,
            Some(cache_root),
            registry,
            &mut copy_structs,
            &mut all_struct_fields,
        );
    }
    merge_wj_meta_signatures_from_dir_inner(
        root,
        Some(cache_root),
        registry,
        &mut copy_structs,
        &mut all_struct_fields,
    );
    load_project_root_metadata(root, registry, &mut copy_structs, &mut all_struct_fields);
    type_metadata::infer_copy_from_metadata_structs(&all_struct_fields, &mut copy_structs);
    for name in &copy_structs {
        analyzer.register_copy_struct(name);
    }
}

/// Load each external dependency's `metadata.json` and register both bare and
/// `crate_key::fn` signature keys so qualified call sites resolve under IR
// fail-closed.
pub fn merge_external_crate_metadata_with_aliases(
    external_paths: &HashMap<String, std::path::PathBuf>,
    registry: &mut crate::analyzer::SignatureRegistry,
    analyzer: Option<&mut crate::analyzer::Analyzer>,
) {
    let mut copy_structs = Vec::new();
    let mut all_struct_fields: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for (crate_key, path) in external_paths {
        if let Some(meta_path) = crate_metadata::resolve_metadata_json_path(path) {
            crate_metadata::merge_crate_metadata_file_with_alias(
                &meta_path,
                registry,
                &mut copy_structs,
                &mut all_struct_fields,
                Some(crate_key.as_str()),
            );
            continue;
        }
        // Path-dep `build/` trees often have generated `lib.rs` without `--library`
        // metadata.json. Recover `emitted_rust_ref_params` from the published ABI.
        generated_rust_signatures::merge_generated_rust_dir_with_alias(
            path,
            registry,
            Some(crate_key.as_str()),
        );
    }
    type_metadata::infer_copy_from_metadata_structs(&all_struct_fields, &mut copy_structs);
    if let Some(analyzer) = analyzer {
        for name in &copy_structs {
            analyzer.register_copy_struct(name);
        }
    }
}

/// Load metadata from multiple root directories, merging all results.
/// Used when cross-crate dependencies need to be resolved.
pub fn merge_wj_meta_signatures_and_copy_structs_multi(
    roots: &[&Path],
    cache_root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
    analyzer: &mut crate::analyzer::Analyzer,
) {
    let mut copy_structs = Vec::new();
    let mut all_struct_fields: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for root in roots {
        sidecar_policy::merge_root(root, cache_root, registry, &mut copy_structs, &mut all_struct_fields);
    }
    // Project-root metadata.json is the authoritative source (full multi-pass
    // analysis). Load it last so it overrides stale per-file .wj.meta entries.
    for root in roots {
        load_project_root_metadata(root, registry, &mut copy_structs, &mut all_struct_fields);
    }
    type_metadata::infer_copy_from_metadata_structs(&all_struct_fields, &mut copy_structs);
    for name in &copy_structs {
        analyzer.register_copy_struct(name);
    }
}

/// Load `*.wj.meta` from a single directory only — no `.wj-cache` side-load.
///
/// Used for the compiler's stdlib baseline so project/test caches cannot poison
/// unqualified method consensus (`method_mutates_receiver("render")`).
#[cfg(test)]
pub fn merge_wj_meta_signatures_from_dir_only(
    root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
) {
    let mut copy_structs = Vec::new();
    let mut all_struct_fields = HashMap::new();
    // Hand-authored, embedded metadata (`stdlib_meta/`): the one place sidecars are inputs by design.
    let prev = TRUSTED_SIDECAR_DIR.with(|c| c.replace(true));
    merge_wj_meta_signatures_from_dir_inner(
        root,
        None,
        registry,
        &mut copy_structs,
        &mut all_struct_fields,
    );
    TRUSTED_SIDECAR_DIR.with(|c| c.set(prev));
}

/// Public accessor for `merge_wj_meta_signatures_from_dir_inner` (used by compiler multipass).
/// Scans both the cache directory and the source root for `.wj.meta` files.
/// Loads the project-root `metadata.json` last as authoritative source. `unwritten` as in
/// [`merge_wj_meta_signatures_for_crate_build`]: a dependency root may lie in the crate being built.
pub fn merge_wj_meta_signatures_from_dir_inner_pub(
    root: &Path,
    cache_root: &Path,
    unwritten: &build_sidecars::Unwritten,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) {
    within_scope(sidecar_policy::PeerScope::new(root, None, cache_root).without(unwritten), || {
        sidecar_policy::merge_root(root, cache_root, registry, copy_structs, all_struct_fields)
    });
    load_project_root_metadata(root, registry, copy_structs, all_struct_fields);
}

/// Merge one cached `.wj.meta` file and nothing else. `merge_wj_meta_signatures_from_dir_inner_pub` treats its
/// argument as a source root and merges the whole project cache, which makes a per-file call quadratic.
/// True when the file was read and merged (it is a current cache entry the build may read).
pub fn merge_wj_meta_signatures_from_file_pub(
    meta_file: &Path,
    cache_root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) -> bool {
    merge_single_wj_meta_file(meta_file, Some(cache_root), registry, copy_structs, all_struct_fields)
}

/// `cache_root`: the shared cache root (`None` only for the trusted `stdlib_meta/` directory, which is not a cache).
fn merge_wj_meta_signatures_from_dir_inner(
    root: &Path,
    cache_root: Option<&Path>,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) {
    // If root is a file (e.g. metadata.json passed directly), handle it
    if root.is_file() {
        if let Some(name) = root.file_name().and_then(|n| n.to_str()) {
            if name == "metadata.json" {
                crate_metadata::merge_crate_metadata_file(
                    root,
                    registry,
                    copy_structs,
                    all_struct_fields,
                );
            } else if name.ends_with(".wj.meta") {
                let _ = merge_single_wj_meta_file(root, cache_root, registry, copy_structs, all_struct_fields);
            }
        }
        return;
    }

    crate::metadata::scan_stats::dir_listed();
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            merge_wj_meta_signatures_from_dir_inner(
                &path,
                cache_root,
                registry,
                copy_structs,
                all_struct_fields,
            );
        } else if path.to_string_lossy().ends_with(".wj.meta") {
            let _ = merge_single_wj_meta_file(&path, cache_root, registry, copy_structs, all_struct_fields);
        } else if path
            .file_name()
            .map(|n| n == "metadata.json")
            .unwrap_or(false)
        {
            crate_metadata::merge_crate_metadata_file(
                &path,
                registry,
                copy_structs,
                all_struct_fields,
            );
        }
    }
}

/// Load the project-root `metadata.json` as the final authoritative step.
/// This ensures crate-level metadata (from a full multi-pass analysis) overrides
/// any stale per-file `.wj.meta` entries that may have incorrect ownership inference.
fn load_project_root_metadata(
    root: &Path,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) {
    if let Some(project_root) = crate_metadata::find_project_root(root) {
        let meta_path = project_root.join("metadata.json");
        if meta_path.exists() {
            crate_metadata::merge_crate_metadata_file(
                &meta_path,
                registry,
                copy_structs,
                all_struct_fields,
            );
        }
    }
}

/// A `.wj.meta` sidecar is analysis output, never an input to be trusted blindly. A cached sidecar is used only when it
/// carries a fingerprint, was written by this compiler (same binary content), and its source still exists with the
/// text it was written for; anything else (no fingerprint, another compiler, an edited or deleted source) is stale
/// and ignored, so a cache can never change what a clean build emits. The compiler's own embedded `stdlib_meta/` is
/// read from memory and does not pass through here.
fn wj_meta_is_current(path: &Path, cache_root: Option<&Path>, meta: &ModuleMetadata) -> bool {
    if TRUSTED_SIDECAR_DIR.with(|c| c.get()) {
        return true;
    }
    let Some(fp) = &meta.analysis_fingerprint else {
        return false;
    };
    if fp.compiler_version != crate::compiler::incremental::compiler_build_identity() {
        return false;
    }
    match sidecar_policy::sidecar_source(path, cache_root) {
        Some(source_path) => match std::fs::read_to_string(&source_path) {
            Ok(source) => fp.content_hash == crate::compiler::incremental::hash_source(&source),
            Err(_) => false,
        },
        None => false,
    }
}

thread_local! {
    /// Set while loading the compiler's own `stdlib_meta/`: sidecars there are intentional inputs.
    static TRUSTED_SIDECAR_DIR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Sidecars of the sources currently being compiled. A file's own previous `.wj.meta` is an
    /// output of that file; reading it back as an input makes the result depend on whether an
    /// earlier build left a cache behind (cold and warm builds must emit identical code).
    static OWN_META_PATHS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    /// What the crate metadata of the root being merged declares (see `sidecar_policy`).
    static DECLARED: std::cell::RefCell<Option<sidecar_policy::Declared>> = const { std::cell::RefCell::new(None) };
    /// The build being fed by peer sidecars: where their sources live and which modules it reaches.
    static PEER_SCOPE: std::cell::RefCell<Option<sidecar_policy::PeerScope>> = const { std::cell::RefCell::new(None) };
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Run `f` with the sidecars of `source` excluded from every metadata merge on this thread.
pub fn with_own_meta_excluded<R>(source: &Path, cache_root: &Path, f: impl FnOnce() -> R) -> R {
    let paths = vec![crate_metadata::meta_cache_path(source, cache_root)];
    let prev = OWN_META_PATHS.with(|c| std::mem::replace(&mut *c.borrow_mut(), paths));
    let out = f();
    OWN_META_PATHS.with(|c| *c.borrow_mut() = prev);
    out
}

fn merge_single_wj_meta_file(
    path: &Path,
    cache_root: Option<&Path>,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) -> bool {
    // Analysis metadata is read from the cache only; a `*.wj.meta` beside a source is a legacy sidecar
    // (`wj clean --sidecars` removes it) and must not influence the build.
    if !TRUSTED_SIDECAR_DIR.with(|c| c.get()) && !crate_metadata::is_cache_location(path, cache_root) {
        return false;
    }
    if OWN_META_PATHS.with(|c| c.borrow().iter().any(|own| same_file(own, path))) {
        return false;
    }
    // Reachability is decided by the file name (the module it describes), so a peer the build does not reach is
    // never opened: a single-file build reads only the metadata of modules it names, however large the project's
    // cache is (docs/economics C12; gate: tests/meta_scan_locality.rs).
    if !PEER_SCOPE.with(|c| c.borrow().as_ref().is_none_or(|scope| scope.reaches(path))) {
        return false;
    }
    scan_stats::meta_file_read();
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(mod_meta) = serde_json::from_str::<ModuleMetadata>(&text) else {
        return false;
    };
    if !wj_meta_is_current(path, cache_root, &mod_meta) {
        return false;
    }
    PEER_SCOPE.with(|c| {
        if let Some(facts) = c.borrow_mut().as_mut().and_then(|scope| scope.facts.as_mut()) {
            facts.insert(path.to_path_buf(), build_sidecars::facts_of(&mod_meta));
        }
    });
    let mut mod_meta = mod_meta;
    DECLARED.with(|c| sidecar_policy::drop_declared(c.borrow().as_ref(), &mut mod_meta));
    merge_module_metadata(&mod_meta, registry, copy_structs, all_struct_fields);
    true
}

/// Merge one hand-authored `*.wj.meta` sidecar given as bytes (the `stdlib_meta/` files baked into the binary, read from
/// memory by `SignatureRegistry::load_stdlib_meta`). False when the bytes are not a sidecar.
pub fn merge_wj_meta_bytes(bytes: &[u8], registry: &mut crate::analyzer::SignatureRegistry) -> bool {
    let Ok(mod_meta) = serde_json::from_slice::<ModuleMetadata>(bytes) else {
        return false;
    };
    merge_module_metadata(&mod_meta, registry, &mut Vec::new(), &mut HashMap::new());
    true
}

fn merge_module_metadata(
    mod_meta: &ModuleMetadata,
    registry: &mut crate::analyzer::SignatureRegistry,
    copy_structs: &mut Vec<String>,
    all_struct_fields: &mut HashMap<String, Vec<Vec<String>>>,
) {
    function_metadata::merge_module_metadata_signatures(mod_meta, registry);
    let meta_copy_set: HashSet<&str> = mod_meta.copy_structs.iter().map(|s| s.as_str()).collect();
    copy_structs.extend(mod_meta.copy_structs.iter().cloned());
    for (struct_name, fields) in &mod_meta.structs {
        // Only add field info for structs the upstream crate marked as Copy.
        // Types that opted out (e.g., @derive(Debug, Clone) without Copy, or
        // types with Drop impls) must not be re-inferred as Copy based solely
        // on their field types.
        if meta_copy_set.contains(struct_name.as_str()) {
            let field_types: Vec<String> = fields.values().cloned().collect();
            all_struct_fields
                .entry(struct_name.clone())
                .or_default()
                .push(field_types);
        }
    }
}

/// Build pre-analysis metadata from AST items only (no registry needed).
/// Used during library compilation to seed `CrateMetadata` before ownership analysis.
pub fn collect_ast_skeleton_metadata(program: &crate::parser::Program) -> ModuleMetadata {
    use crate::parser::ast::core::Item;

    let mut meta = ModuleMetadata::new(String::new());
    for item in &program.items {
        match item {
            Item::Struct { decl, .. } => {
                let mut fields = HashMap::new();
                for field in &decl.fields {
                    fields.insert(
                        field.name.clone(),
                        ModuleMetadata::serialize_type(&field.field_type),
                    );
                }
                meta.structs.insert(decl.name.clone(), fields);
            }
            Item::Function { decl, .. } => {
                let param_types: Vec<_> = decl.parameters.iter().map(|p| p.type_.clone()).collect();
                meta.functions.insert(
                    decl.name.clone(),
                    FunctionSignature {
                        params: param_types
                            .iter()
                            .map(ModuleMetadata::serialize_type)
                            .collect(),
                        formal_params: param_types
                            .iter()
                            .map(ModuleMetadata::serialize_type)
                            .collect(),
                        return_type: decl
                            .return_type
                            .as_ref()
                            .map(ModuleMetadata::serialize_type),
                        is_associated: false,
                        parent_type: None,
                        param_ownership: default_skeleton_param_ownership_from_types(&param_types),
                        emitted_rust_ref_params: None,
                        string_ref_string_formal_params: None,
                        forwarding_borrow_params: None,
                        has_self_receiver: false,
                        is_extern: decl.is_extern,
                        is_trait_method: false,
                    },
                );
            }
            Item::Impl { block, .. } => {
                for func_decl in &block.functions {
                    let param_types: Vec<_> = func_decl
                        .parameters
                        .iter()
                        .map(|p| p.type_.clone())
                        .collect();
                    let full_name = format!("{}::{}", block.type_name, func_decl.name);
                    meta.functions.insert(
                        full_name,
                        FunctionSignature {
                            params: param_types
                                .iter()
                                .map(ModuleMetadata::serialize_type)
                                .collect(),
                            formal_params: param_types
                                .iter()
                                .map(ModuleMetadata::serialize_type)
                                .collect(),
                            return_type: func_decl
                                .return_type
                                .as_ref()
                                .map(ModuleMetadata::serialize_type),
                            is_associated: true,
                            parent_type: Some(block.type_name.clone()),
                            param_ownership: default_skeleton_param_ownership_from_types(
                                &param_types,
                            ),
                            emitted_rust_ref_params: None,
                            string_ref_string_formal_params: None,
                            forwarding_borrow_params: None,
                            has_self_receiver: false,
                            is_extern: false,
                            is_trait_method: false,
                        },
                    );
                }
            }
            _ => {}
        }
    }
    meta
}

/// Collect pre-analysis metadata from the AST and merge it into a CrateMetadata.
/// Derives the `module_path` from the file stem.
pub fn merge_file_skeleton_into_crate(
    crate_metadata: &mut CrateMetadata,
    file: &std::path::Path,
    program: &crate::parser::Program,
) {
    let mut module_meta = collect_ast_skeleton_metadata(program);
    module_meta.module_path = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    crate_metadata.merge_module(&module_meta);
    crate_metadata
        .string_consts
        .extend(crate_metadata::collect_string_const_names(program));
    crate_metadata.variant_payloads.extend(crate_metadata::collect_variant_payloads(program));
    crate_metadata.consts.extend(crate_metadata::collect_const_types(std::slice::from_ref(program)));
    crate_metadata.string_consts.sort();
    crate_metadata.string_consts.dedup();
}

/// Build a ModuleMetadata from analyzed program items and a converged signature registry.
/// This extracts function/impl/struct/trait metadata from the AST using the registry.
/// Used by both single-file and multipass compilation pipelines.
pub fn collect_analyzed_module_metadata(
    module_name: &str,
    program: &crate::parser::Program,
    registry: &crate::analyzer::SignatureRegistry,
    copy_structs: Vec<String>,
) -> ModuleMetadata {
    use crate::parser::ast::core::Item;

    let mut meta = ModuleMetadata::new(module_name.to_string());
    for item in &program.items {
        match item {
            Item::Function { decl, .. } => {
                let module_recv = (!module_name.is_empty()).then_some(module_name);
                // Identity first (C3): the bare key belongs to whichever homonym registered last.
                let qualified = format!("{}::{}", module_name, decl.name);
                let own = registry.get_signature(&qualified).or_else(|| registry.get_signature(&decl.name));
                let sig = own.or_else(|| {
                    crate::analyzer::stdlib_method_traits::lookup_method_signature(
                        &decl.name,
                        module_recv,
                        registry,
                    )
                });
                if let Some(sig) = sig {
                    let key = if own.is_some() { decl.name.clone() } else { qualified };
                    let mut meta_sig = metadata_function_sig_from_analyzer(sig, false, None);
                    stamp_trait_method_flag(registry, &key, &mut meta_sig);
                    meta.functions.insert(key, meta_sig);
                }
            }
            Item::Impl { block, .. } => {
                for func_decl in &block.functions {
                    let full_name = format!("{}::{}", block.type_name, func_decl.name);
                    if let Some(sig) =
                        crate::analyzer::stdlib_method_traits::lookup_method_signature(
                            &func_decl.name,
                            Some(block.type_name.as_str()),
                            registry,
                        )
                    {
                        let mut meta_sig = metadata_function_sig_from_analyzer(
                            sig,
                            true,
                            Some(block.type_name.clone()),
                        );
                        stamp_trait_method_flag(registry, &full_name, &mut meta_sig);
                        meta.functions.insert(full_name, meta_sig);
                    }
                }
            }
            Item::Struct { decl, .. } => {
                let mut fields = HashMap::new();
                for field in &decl.fields {
                    fields.insert(
                        field.name.clone(),
                        ModuleMetadata::serialize_type(&field.field_type),
                    );
                }
                meta.structs.insert(decl.name.clone(), fields);
            }
            Item::Trait { decl, .. } => {
                for method in &decl.methods {
                    let full_name = format!("{}::{}", decl.name, method.name);
                    if let Some(sig) =
                        crate::analyzer::stdlib_method_traits::lookup_method_signature(
                            &method.name,
                            Some(decl.name.as_str()),
                            registry,
                        )
                    {
                        let mut meta_sig =
                            metadata_function_sig_from_analyzer(sig, true, Some(decl.name.clone()));
                        meta_sig.is_trait_method = true;
                        meta.functions.insert(full_name, meta_sig);
                    }
                }
            }
            _ => {}
        }
    }
    meta.copy_structs = copy_structs;

    // Collect structs that explicitly opted out of Copy via @derive() without Copy
    for item in &program.items {
        if let Item::Struct { decl, .. } = item {
            let has_derive_without_copy = decl.decorators.iter().any(|d| {
                d.name == "derive"
                    && !d.arguments.iter().any(|(_, arg)| {
                        matches!(arg, crate::parser::Expression::Identifier { name, .. } if name == "Copy")
                    })
            });
            if has_derive_without_copy {
                meta.non_copy_structs.push(decl.name.clone());
            }
        }
    }

    meta
}

/// Write a ModuleMetadata to the .wj.meta cache file for the given source path (`cache_root`: the shared cache root).
pub fn write_module_meta_cache(source_file: &Path, cache_root: &Path, meta: &ModuleMetadata) -> std::io::Result<()> {
    let meta_path = meta_cache_path(source_file, cache_root);
    if let Some(parent) = meta_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Lists are sets: written sorted so a rewrite of the same analysis yields the same bytes.
    let mut meta = meta.clone();
    for list in [&mut meta.copy_structs, &mut meta.non_copy_structs] {
        list.sort();
        list.dedup();
    }
    if let Ok(json) = serde_json::to_string_pretty(&meta) {
        crate::compiler::write_if_changed(&meta_path, &json)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
    }
    Ok(())
}

pub fn emit_module_meta_for_file_with_fingerprint(
    source_file: &Path,
    cache_root: &Path,
    program: &crate::parser::Program,
    registry: &crate::analyzer::SignatureRegistry,
    copy_structs: Vec<String>,
    analysis_fingerprint: Option<AnalysisFingerprint>,
) {
    let module_name = source_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let mut meta = collect_analyzed_module_metadata(module_name, program, registry, copy_structs);
    meta.analysis_fingerprint = analysis_fingerprint;
    let _ = write_module_meta_cache(source_file, cache_root, &meta);
}

#[cfg(test)]
mod tests;
