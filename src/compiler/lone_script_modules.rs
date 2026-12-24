//! The file a single-file build is given is the crate root of that build (a lone script, or a project's `main.wj`
//! built alone with `wj build src/main.wj`): the modules it declares with `mod name` (`name.wj` or `name/mod.wj`
//! beside the declaring file, recursively) are part of its build, exactly as in a project build. Each is generated
//! as a module file next to the entry's output; a generated `mod.rs` re-exports its public children
//! (`pub use self::child::*`), the rule the resolver and the interpreter follow (`lookup_child_reexports`).
//!
//! Where the modules are looked up is `module_system::project::entry_module_roots`, the rule the interpreter loads a
//! script by: a crate root (`main.wj`, a declared binary) owns its directory; a script anywhere in a package also
//! reaches the package's modules (`use crate::util` from a runner kept outside the source directory). A module is
//! generated at its path relative to the root it was found in, next to the entry's output.

use std::path::{Path, PathBuf};

/// The files a single-file build of `path` compiles: the modules the entry declares (first, so the entry reads
/// their current metadata), then the entry. A library build compiles `wj_files` only.
pub(super) fn lone_script_files(path: &Path, wj_files: &[PathBuf], library: bool, config: &crate::compiler_config::CompilerConfig) -> anyhow::Result<Vec<PathBuf>> {
    if library || !path.is_file() {
        return Ok(wj_files.to_vec());
    }
    let mut modules = Vec::new();
    let roots = module_roots(path);
    collect_declared_modules(path, path, &roots, config.entry_use_paths_name_sibling_modules, &mut modules, &mut Vec::new())?;
    modules.retain(|m| !wj_files.contains(m));
    let mut modules = callees_first(modules, &roots);
    modules.extend(wj_files.iter().cloned());
    Ok(modules)
}

/// `modules` reordered so a module comes after the modules it takes names from with `use crate::..` (a stable
/// depth-first order: the declared order otherwise). Each file is generated from the metadata of the files already
/// generated, so a caller generated before its callee's module sees the callee's default signatures
/// (`push2(g.clone(), ..)`, `chk("lit")`) and is generated again (`compiler::settling`). Modules importing each other
/// keep their declared order.
fn callees_first(modules: Vec<PathBuf>, roots: &[PathBuf]) -> Vec<PathBuf> {
    fn visit(i: usize, deps: &[Vec<usize>], state: &mut [u8], out: &mut Vec<usize>) {
        if state[i] != 0 {
            return;
        }
        state[i] = 1;
        for &d in &deps[i] {
            visit(d, deps, state, out);
        }
        state[i] = 2;
        out.push(i);
    }
    let names: Vec<ModuleNames> = modules.iter().map(|m| ModuleNames::of(m, &modules)).collect();
    let deps: Vec<Vec<usize>> = (0..modules.len()).map(|i| names_taken_from(i, &modules, &names, roots)).collect();
    let mut state = vec![0u8; modules.len()];
    let mut order = Vec::new();
    for i in 0..modules.len() {
        visit(i, &deps, &mut state, &mut order);
    }
    order.into_iter().map(|i| modules[i].clone()).collect()
}

/// What a module file of the build says about names: its `use` paths, the items it declares and its child modules
/// (places in the list of the build's modules).
#[derive(Default)]
struct ModuleNames {
    uses: Vec<String>,
    items: Vec<String>,
    children: Vec<usize>,
}

impl ModuleNames {
    fn of(file: &Path, modules: &[PathBuf]) -> ModuleNames {
        use crate::parser::Item;
        let mut out = ModuleNames::default();
        let Ok(source) = std::fs::read_to_string(file) else { return out };
        let Ok((_parser, program)) = super::parse_wj_source(file, &source) else { return out };
        let dir = file.parent().unwrap_or(Path::new("."));
        let child_dir = dir.join(file.file_stem().unwrap_or_default());
        for item in &program.items {
            match item {
                Item::Use { path, .. } => out.uses.push(path.join("::")),
                Item::Mod { name, items, .. } if items.is_empty() => {
                    let places = [dir.join(format!("{name}.wj")), dir.join(name).join("mod.wj"), child_dir.join(format!("{name}.wj"))];
                    out.children.extend(modules.iter().position(|m| m != file && places.iter().any(|p| same_file(p, m))));
                }
                _ => out.items.extend(declared_name(item).map(str::to_string)),
            }
        }
        out
    }
}

/// The modules file `i` takes names from: the module each `use crate::a::b::name` leads to, through the re-exports of
/// a directory module (`crate::shapes::Circle` declared in `shapes/circle.wj`), and then its own child modules.
fn names_taken_from(i: usize, modules: &[PathBuf], names: &[ModuleNames], roots: &[PathBuf]) -> Vec<usize> {
    /// The modules under `at` (itself and its children, as far as their names are re-exported) that declare `name`;
    /// all of them for a glob or the module itself.
    fn declaring(at: usize, name: Option<&str>, names: &[ModuleNames], seen: &mut Vec<usize>, out: &mut Vec<usize>) {
        if seen.contains(&at) {
            return;
        }
        seen.push(at);
        for &c in &names[at].children {
            declaring(c, name, names, seen, out);
        }
        if name.is_none_or(|n| names[at].items.iter().any(|d| d == n)) {
            out.push(at);
        }
    }
    let mut out = Vec::new();
    for joined in &names[i].uses {
        let Some(rest) = joined.strip_prefix("crate::") else { continue };
        // `a::b::{c, d}`: the module `a::b`, or `a::b::c` when `c` is itself a module.
        let (base, group) = match rest.split_once("::{") {
            Some((base, group)) => (base, group.trim_end_matches('}').split(',').map(str::trim).filter(|n| !n.is_empty()).collect::<Vec<_>>()),
            None => (rest, Vec::new()),
        };
        let base: Vec<&str> = base.split("::").filter(|s| !s.is_empty()).collect();
        let paths: Vec<Vec<&str>> = if group.is_empty() { vec![base] } else { group.into_iter().map(|n| base.iter().copied().chain([n]).collect()).collect() };
        for segs in paths {
            // The longest prefix naming a module file (`a::b::f` is the function `f` of module `a::b`).
            let found = (1..=segs.len()).rev().find_map(|k| {
                roots.iter().find_map(|root| {
                    let rel = segs[..k].join("/");
                    [root.join(format!("{rel}.wj")), root.join(&rel).join("mod.wj")].into_iter().find(|p| p.is_file()).map(|p| (k, p))
                })
            });
            let Some((k, at)) = found.and_then(|(k, f)| modules.iter().position(|m| same_file(m, &f)).map(|at| (k, at))) else { continue };
            let name = segs.get(k).copied().filter(|n| *n != "*");
            let from = out.len();
            declaring(at, name, names, &mut Vec::new(), &mut out);
            if out.len() == from {
                out.push(at);
            }
        }
    }
    out.extend(&names[i].children);
    out.retain(|d| *d != i);
    out
}

/// The directories the modules of the single-file build of `entry` are looked up in, the entry's own first.
fn module_roots(entry: &Path) -> Vec<PathBuf> {
    crate::module_system::project::entry_module_roots(entry)
}

/// The root a module file of the build belongs to: the first root that holds the module's top-level name as a
/// module file (`name.wj` / `name/mod.wj`), the order modules are looked up in; the entry's own directory otherwise.
fn root_of_module<'a>(roots: &'a [PathBuf], module: &Path) -> &'a Path {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let module = canon(module);
    roots
        .iter()
        .find(|root| {
            module.strip_prefix(canon(root)).ok().and_then(|rel| rel.components().next().map(|c| c.as_os_str().to_string_lossy().to_string())).is_some_and(|first| {
                let name = first.strip_suffix(".wj").unwrap_or(&first);
                crate::module_system::project::module_file_in(root, name).is_some()
            })
        })
        .or(roots.first())
        .map(PathBuf::as_path)
        .unwrap_or(Path::new("."))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// `module` relative to the root it belongs to (`util.wj`, `shapes/mod.wj`).
fn module_rel_path(roots: &[PathBuf], module: &Path) -> PathBuf {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let root = root_of_module(roots, module);
    canon(module).strip_prefix(canon(root)).map(Path::to_path_buf).unwrap_or_else(|_| module.strip_prefix(root).unwrap_or(module).to_path_buf())
}

/// The name a top-level item declares in its module.
fn declared_name<'a>(item: &'a crate::parser::Item<'_>) -> Option<&'a str> {
    use crate::parser::Item;
    match item {
        Item::Function { decl, .. } => Some(decl.name.as_str()),
        Item::Struct { decl, .. } => Some(decl.name.as_str()),
        Item::Enum { decl, .. } => Some(decl.name.as_str()),
        Item::Trait { decl, .. } => Some(decl.name.as_str()),
        Item::Const { name, .. } | Item::Static { name, .. } | Item::Mod { name, .. } => Some(name.as_str()),
        Item::TypeAlias { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

/// The first segments of the `use crate::<module>::...` paths of `program` that name no item the program itself
/// declares: they name modules of the crate root, i.e. siblings of the entry file (decided by declaration: an item
/// the entry declares, `fn`/`struct`/`enum`/`trait`/`const`/`static`/`mod`, is not a module).
fn crate_root_modules_used(program: &crate::parser::Program<'_>) -> Vec<String> {
    use crate::parser::Item;
    let declared: Vec<&str> = program.items.iter().filter_map(declared_name).collect();
    let mut used: Vec<String> = Vec::new();
    for item in &program.items {
        if let Item::Use { path, .. } = item {
            // A braced import is one parser segment (`crate::a::buf::{f, g}`): read the joined path, not the segments.
            let joined = path.join("::");
            let Some(rest) = joined.strip_prefix("crate::") else { continue };
            let names: Vec<&str> = match rest.strip_prefix('{') {
                Some(group) => group.trim_end_matches('}').split(',').map(str::trim).collect(),
                None => vec![rest.split("::").next().unwrap_or("")],
            };
            for name in names.into_iter().filter(|n| !n.is_empty() && *n != "*" && *n != "self") {
                if !declared.contains(&name) && !used.iter().any(|u| u == name) {
                    used.push(name.to_string());
                }
            }
        }
    }
    used
}

/// `use crate::name` where `name` is no item of the file, no module file in any root the build looks in, and no
/// declared dependency: a build error (WJ0006), naming the module and the places looked.
fn missing_crate_module(program: &crate::parser::Program<'static>, roots: &[PathBuf], file: &Path) -> anyhow::Result<()> {
    let deps = crate::project_paths::manifest_dependency_names(file);
    for name in crate_root_modules_used(program) {
        if deps.contains(&name) || roots.iter().any(|r| crate::module_system::project::module_file_in(r, &name).is_some()) {
            continue;
        }
        let looked: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
        anyhow::bail!(
            "error[WJ0006]: unresolved import `crate::{name}`: no module named `{name}` (looked for `{name}.wj` or `{name}/mod.wj` in: {}; and no dependency `{name}` in wj.toml)",
            looked.join(", ")
        );
    }
    Ok(())
}

/// The entry file's `mod name` declarations for the sibling modules its `use crate::name::...` paths reach, added
/// to `program` so the generated `main.rs` declares them (`mod adapters;`), as a project build's crate root does.
/// Only a name whose `name.wj` or `name/mod.wj` exists in one of `roots` is declared; any other `use crate::name` that is not an item of the file is an error (`missing_crate_module`).
///
/// `reached` are the top-level modules the build generates for other reasons (a module of the build names them with
/// its own `use crate::name`): a generated module the crate root does not declare is not part of the crate, so the
/// entry declares those too.
pub(super) fn declare_used_crate_modules(program: &mut crate::parser::Program<'static>, roots: &[PathBuf], reached: &[String]) {
    let mut used = crate_root_modules_used(program);
    for name in reached {
        if !used.contains(name) {
            used.push(name.clone());
        }
    }
    for name in used {
        if !roots.iter().any(|root| crate::module_system::project::module_file_in(root, &name).is_some()) {
            continue;
        }
        let already = program.items.iter().any(|i| matches!(i, crate::parser::Item::Mod { name: n, .. } if *n == name));
        if !already {
            let location = program.items.iter().find_map(|i| match i {
                crate::parser::Item::Use { location, .. } => Some(location.clone()),
                _ => None,
            });
            if let Some(location) = location {
                program.items.insert(0, crate::parser::Item::Mod { name: name.clone(), items: Vec::new(), is_public: false, location });
            }
            // `use crate::util` imports the module itself; the `mod util;` just declared already binds that name in the
            // crate root, and keeping both is rustc E0255 (the name defined twice).
            program.items.retain(|i| {
                !matches!(i, crate::parser::Item::Use { path, alias: None, is_pub: false, .. } if path.len() == 2 && path[0] == "crate" && path[1] == name)
            });
        }
    }
}

/// Where a declared module of the entry at `entry` is generated: its path relative to the root it belongs to,
/// under `output` (`dep.wj` -> `out/dep.rs`, `shapes/mod.wj` -> `out/shapes/mod.rs`).
/// The generator learns that position (a declared `x/mod.wj` is generated as `mod.rs`, which re-exports its children).
pub(super) fn declared_module_output(
    entry: &Path,
    module: &Path,
    output: &Path,
    codegen: &mut crate::codegen::rust::CodeGenerator<'_>,
) -> anyhow::Result<PathBuf> {
    let roots = module_roots(entry);
    let base = root_of_module(&roots, module);
    let out = output.join(module_rel_path(&roots, module)).with_extension("rs");
    // A directory module's own items go to `_mod_items.rs`, as in a project build; the shared writer then produces
    // its `mod.rs` (`write_directory_module_files`).
    let out = if out.file_name().is_some_and(|n| n == "mod.rs") { out.with_file_name("_mod_items.rs") } else { out };
    super::ensure_output_parent_dir(&out)?;
    codegen.set_output_position(out.clone(), output.to_path_buf(), base.to_path_buf());
    Ok(out)
}

/// The generator of `file` learns its source, and the extension traits (methods added to a dependency's type) the files
/// of this build declare with the module each is in, so they answer in every module as in a project build.
pub(super) fn set_file(
    codegen: &mut crate::codegen::rust::CodeGenerator<'_>,
    file: &Path,
    path: &Path,
    wj_files: &[PathBuf],
    library: bool,
    config: &crate::compiler_config::CompilerConfig,
) -> anyhow::Result<()> {
    use crate::codegen::rust::extension_trait_lowering::{
        file_extension_traits, has_inherent_impl,
    };
    codegen.set_source_file(file);
    let deps = crate::module_system::project::find_manifest_dir(path)
        .map(|dir| crate::module_system::project::dependency_crate_names(&dir))
        .unwrap_or_default();
    if library || !path.is_file() || deps.is_empty() {
        return Ok(());
    }
    let roots = module_roots(path);
    let module_of = |f: &Path| -> Vec<String> {
        if same_file(f, path) {
            return Vec::new(); // the entry is the crate root
        }
        crate::analyzer::type_collector::wj_file_to_module_path(
            Path::new(""),
            &module_rel_path(&roots, f),
        )
        .unwrap_or_default()
    };
    let mut traits = Vec::new();
    for f in lone_script_files(path, wj_files, library, config)? {
        let (_parser, program) = super::parse_wj_source(&f, &std::fs::read_to_string(&f)?)?;
        if has_inherent_impl(&program) {
            // a file of this build is generated without a source root: its traits are named by the file's stem
            let stem = f
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| *s != "mod")
                .unwrap_or_default();
            traits.extend(
                file_extension_traits(&program, &deps, stem)
                    .into_iter()
                    .map(|t| (module_of(&f), t)),
            );
        }
    }
    codegen.set_package_extension_traits(Some(module_of(file)), traits);
    Ok(())
}

/// The module files `file` declares by `mod name` without a body, and theirs, depth first.
/// `roots` are the directories `use crate::name` paths resolve against (`module_roots`), the entry's own first. A
/// `use crate::name` path names a module only when `name.wj` or `name/mod.wj` exists in one (otherwise it is left as
/// written). The entry's own `mod name` is found beside it, else in the other roots, as its `use crate::name` is.
fn collect_declared_modules(entry: &Path, file: &Path, roots: &[PathBuf], use_paths: bool, out: &mut Vec<PathBuf>, in_progress: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    // Modules may name each other (`use crate::b` in a, `use crate::a` in b): a file being collected is not entered again.
    if in_progress.iter().any(|p| same_file(p, file)) {
        return Ok(());
    }
    in_progress.push(file.to_path_buf());
    let Ok(source) = std::fs::read_to_string(file) else { return Ok(()) };
    let Ok((_parser, program)) = super::parse_wj_source(file, &source) else { return Ok(()) };
    let entry_program_used = crate_root_modules_used(&program);
    let dir = file.parent().unwrap_or(Path::new("."));
    // `dep/mod.wj` declares its children beside itself; `dep.wj` declares them in `dep/`.
    let child_dir = if file.file_stem().is_some_and(|s| s == "mod") {
        dir.to_path_buf()
    } else {
        dir.join(file.file_stem().unwrap_or_default())
    };
    let names: Vec<String> = program
        .items
        .iter()
        .filter_map(|item| match item {
            crate::parser::Item::Mod { name, items, .. } if items.is_empty() => Some(name.clone()),
            _ => None,
        })
        .collect();
    for name in names {
        let found = [dir.join(format!("{name}.wj")), dir.join(&name).join("mod.wj"), child_dir.join(format!("{name}.wj"))]
            .into_iter()
            .find(|p| p.is_file() && p != file)
            .or_else(|| {
                (file == entry).then(|| roots.iter().skip(1).find_map(|r| crate::module_system::project::module_file_in(r, &name))).flatten()
            });
        if let Some(module) = found.filter(|m| !out.contains(m)) {
            collect_declared_modules(entry, &module, roots, use_paths, out, in_progress)?;
            out.push(module);
        }
    }
    for name in entry_program_used.into_iter().filter(|_| use_paths) {
        if out.iter().any(|m| crate_module_name(roots, m).as_deref() == Some(name.as_str())) {
            continue;
        }
        let found = roots.iter().find_map(|root| crate::module_system::project::module_file_in(root, &name));
        if let Some(module) = found.filter(|p| p.as_path() != file) {
            collect_declared_modules(entry, &module, roots, use_paths, out, in_progress)?;
            if !out.contains(&module) {
                out.push(module);
            }
        }
    }
    Ok(())
}

/// The top-level module a file at `root/name.wj` or `root/name/...` belongs to, `root` being the root it was found in.
fn crate_module_name(roots: &[PathBuf], file: &Path) -> Option<String> {
    let rel = module_rel_path(roots, file);
    let first = rel.components().next()?.as_os_str().to_string_lossy().to_string();
    Some(first.strip_suffix(".wj").unwrap_or(&first).to_string())
}

/// After a single-file build generated the entry's declared modules: each directory module's `mod.rs` (`x/mod.wj`)
/// is written by the writer a project build uses (`pub mod` children and their `pub use self::child::*`
/// re-exports), so `wj build src/main.wj` emits what `wj build src` does for those modules.
pub(super) fn write_directory_module_files(path: &Path, wj_files: &[PathBuf], output: &Path, library: bool, config: &crate::compiler_config::CompilerConfig) -> anyhow::Result<()> {
    let roots = module_roots(path);
    for module in lone_script_files(path, wj_files, library, config)? {
        if wj_files.contains(&module) || module.file_name().is_none_or(|n| n != "mod.wj") {
            continue;
        }
        let base = root_of_module(&roots, &module);
        let rel = module_rel_path(&roots, &module);
        let rel = rel.parent().unwrap_or(Path::new(""));
        crate::build_utils::generate_directory_mod_file(&output.join(rel), Some((output, base)))?;
    }
    Ok(())
}

/// Parse one script of a lone-script build; a lone `main.wj` (a file given to `wj build`, not a project directory)
/// also declares the sibling modules its `use crate::` paths name.
pub(crate) fn parse_lone_script(
    file: &Path,
    source: &str,
    path: &Path,
    wj_files: &[PathBuf],
    library: bool,
    config: &crate::compiler_config::CompilerConfig,
) -> anyhow::Result<(crate::parser::Parser, crate::parser::Program<'static>)> {
    let (parser, mut program) = super::parse_wj_source(file, source)?;
    if config.entry_use_paths_name_sibling_modules && !library && path.is_file() && wj_files.iter().any(|f| f == file) {
        let roots = module_roots(file);
        // the top-level modules this build generates, whichever file of the build names them
        let reached: Vec<String> = lone_script_files(path, wj_files, library, config)?
            .iter()
            .filter(|m| !wj_files.contains(m))
            .filter_map(|m| crate_module_name(&roots, m))
            .filter(|name| roots.iter().find_map(|r| crate::module_system::project::module_file_in(r, name)).is_some_and(|f| !same_file(&f, file)))
            .collect();
        missing_crate_module(&program, &roots, file)?;
        declare_used_crate_modules(&mut program, &roots, &reached);
    }
    Ok((parser, program))
}

/// A package whose only source is `mod.wj` is a one-module library: built as every multi-module package is, so its
/// items are merged into a crate root (`lib.rs`) and its `metadata.json` is written. The single-file path would
/// leave them in `_mod_items.rs`, which nothing merges without a `--library` build.
pub(super) fn is_lone_module_root(library: bool, path: &Path, wj_files: &[PathBuf]) -> bool {
    !library && path.is_dir() && matches!(wj_files, [only] if only.file_name().is_some_and(|n| n == "mod.wj"))
}
