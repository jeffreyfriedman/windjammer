//! A package's `main.wj` is generated as the binary's own crate (`main.rs`) beside the package's lib: here the names it
//! takes from that lib are written into it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::analyzer::type_collector::wj_file_to_module_path;
use crate::parser::ast::core::Item;
use crate::parser::Program;

/// What a main file can take from the lib of its package.
#[derive(Default)]
pub(super) struct PackageLib {
    name: String,
    /// The modules at its top.
    modules: HashSet<String>,
    shared: SharedNames,
}

impl PackageLib {
    /// The lib beside the package's main file, when that main is built against one.
    pub(super) fn of_entry(
        src_base: &Path,
        base_path: &Path,
        config: &crate::compiler_config::CompilerConfig,
        sources: &[(PathBuf, String)],
        programs: &[Program<'_>],
    ) -> Option<Self> {
        let name = entry_lib_name(src_base, base_path, config)?.replace('-', "_");
        Some(PackageLib { name, modules: public_lib_modules(src_base, sources, programs), shared: shared_names(src_base, sources, programs) })
    }

    /// Rewrite the generated `main.rs` of `program` so that what it takes from the package resolves against the lib.
    pub(super) fn import_into(&self, main_rs: &Path, program: &Program<'_>) -> Result<()> {
        if !main_rs.exists() {
            return Ok(());
        }
        let content = std::fs::read_to_string(main_rs)?;
        let updated = bin_main_against_lib(&content, self, &declared_names(program));
        if updated != content {
            std::fs::write(main_rs, updated)?;
        }
        Ok(())
    }
}

/// The binary is its own crate beside the package lib. The lib's public names are in scope at its root, as they are for
/// the crate root in Windjammer (`util::f()` without `use`), and there `crate::util::f()` finds them too. A module or
/// type `main.wj` declares itself (`mod util`) wins over the lib's: `util::f` and `crate::util::f` are one function.
fn bin_main_against_lib(content: &str, lib: &PackageLib, own: &HashSet<String>) -> String {
    let body = own_modules_from_lib(content.to_string(), &lib.name, &lib.modules);
    let body = name_what_the_lib_shares(body, own, &lib.shared);
    let glob = format!("#[allow(unused_imports)]\nuse {}::*;\n", lib.name);
    if body.contains(&glob) {
        return body;
    }
    let split = body
        .lines()
        .take_while(|l| l.trim_start().starts_with("#!") || l.trim().is_empty())
        .map(|l| l.len() + 1)
        .sum::<usize>()
        .min(body.len());
    format!("{}{}{}", &body[..split], glob, &body[split..])
}

/// The path a main file writes from its own root (`extra`, `self::extra` and `crate::extra` are one module there).
fn from_root(path: &str) -> &str {
    path.strip_prefix("self::").or_else(|| path.strip_prefix("crate::")).unwrap_or(path)
}

/// A main file that imports all of a module it declares, or of one inside it (`mod extra` and `use extra::*`), takes
/// the modules it declares from the lib (`use app::extra;`). Compiled into the bin as well, each of them exists twice,
/// and every name of the glob is ambiguous with the same name from the lib's glob.
fn own_modules_from_lib(body: String, lib_name: &str, lib_modules: &HashSet<String>) -> String {
    let declared = |line: &str| {
        let name = line.strip_prefix("pub ").unwrap_or(line).strip_prefix("mod ")?.strip_suffix(';')?;
        lib_modules.contains(name).then(|| name.to_string())
    };
    let globbed = |name: &String| {
        let import = |line: &str| {
            let path = line.strip_prefix("pub ").unwrap_or(line).strip_prefix("use ")?.strip_suffix("::*;")?;
            Some(from_root(path).split("::").next()? == name)
        };
        body.lines().filter_map(import).any(|found| found)
    };
    if !body.lines().filter_map(declared).any(|name| globbed(&name)) {
        return body;
    }
    let from_lib = |line: &str| match declared(line) {
        Some(name) => format!("{}use {lib_name}::{name};\n", if line.starts_with("pub ") { "pub " } else { "" }),
        None => format!("{line}\n"),
    };
    body.lines().map(from_lib).collect()
}

/// The public names of each module that another file of the package's lib declares too, by module path (`geo::flat`).
type SharedNames = BTreeMap<String, BTreeSet<String>>;

/// `use one::*` in a main file, for the names of `one` that another module of the lib has too. The lib's own glob
/// (`use app::*`) brings each of them from every module, and Rust gives neither glob the preference, so what the
/// program asked for is written out (`use one::get;`). A name that main declares or imports itself keeps that meaning,
/// and one that two of its globs bring stays ambiguous.
fn name_what_the_lib_shares(body: String, own: &HashSet<String>, shared: &SharedNames) -> String {
    let import = |line: &str| Some(line.strip_prefix("pub ").unwrap_or(line).strip_prefix("use ")?.strip_suffix(';')?.to_string());
    let globbed = |line: &str| {
        let path = import(line)?.strip_suffix("::*")?.to_string();
        shared.get(from_root(&path)).map(|names| (path, names))
    };
    let globs: Vec<_> = body.lines().filter_map(globbed).collect();
    let imported = |name: &str| {
        body.lines()
            .filter_map(import)
            .any(|path| bound_names(&path).contains(&name))
    };
    let written = |name: &&String| {
        !own.contains(*name) && !imported(name) && globs.iter().filter(|(_, names)| names.contains(*name)).count() == 1
    };
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        out.push_str(line);
        out.push('\n');
        let Some((path, names)) = globbed(line) else { continue };
        for name in names.iter().filter(written) {
            out.push_str(&format!("#[allow(unused_imports)]\nuse {path}::{name};\n"));
        }
    }
    out
}

/// The names a `use` path binds: the last segment or the alias of each import it writes (`a::get` and `a::{b, c as get}`
/// bind `get`; `b::get::x` binds `x`). A glob binds no name of its own.
fn bound_names(path: &str) -> Vec<&str> {
    let path = path.trim();
    if let Some((prefix, group)) = path.split_once('{') {
        let group = group.strip_suffix('}').unwrap_or(group);
        // `use a::{self, b}`: `self` is the module the group is in
        let module = prefix
            .trim_end_matches("::")
            .rsplit("::")
            .next()
            .unwrap_or("");
        return split_group(group)
            .into_iter()
            .flat_map(bound_names)
            .map(|name| if name == "self" { module } else { name })
            .collect();
    }
    let name = match path.split_once(" as ") {
        Some((_, alias)) => alias.trim(),
        None => path.rsplit("::").next().unwrap_or(path),
    };
    if name == "*" || name.is_empty() {
        Vec::new()
    } else {
        vec![name]
    }
}

/// The imports of a `{..}` group, split at its own commas (not those of a group inside it).
fn split_group(group: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0usize, 0);
    for (i, c) in group.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&group[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&group[start..]);
    parts.into_iter().filter(|p| !p.trim().is_empty()).collect()
}

/// The name an item gives its module, and whether other modules see it.
fn declared_name<'a>(item: &'a Item<'_>) -> Option<(&'a str, bool)> {
    Some(match item {
        Item::Function { decl, .. } => (&decl.name, decl.is_pub),
        Item::Struct { decl, .. } => (&decl.name, decl.is_pub),
        Item::Enum { decl, .. } => (&decl.name, decl.is_pub),
        Item::Trait { decl, .. } => (&decl.name, true),
        Item::Const { name, is_pub, .. } | Item::ExternLet { name, is_pub, .. } | Item::TypeAlias { name, is_pub, .. } => (name, *is_pub),
        Item::Mod { name, is_public, .. } => (name, *is_public),
        Item::Static { name, .. } => (name, false),
        _ => return None,
    })
}

/// Every name `program` declares at its top.
fn declared_names(program: &Program<'_>) -> HashSet<String> {
    program.items.iter().filter_map(declared_name).map(|(name, _)| name.to_string()).collect()
}

fn shared_names(src_base: &Path, sources: &[(PathBuf, String)], programs: &[Program<'_>]) -> SharedNames {
    let mut modules = SharedNames::new();
    let mut declared_in: BTreeMap<String, usize> = BTreeMap::new();
    for ((file, _), program) in sources.iter().zip(programs) {
        let Some(module) = wj_file_to_module_path(src_base, file).filter(|m| m != &["main"]) else { continue };
        let names: BTreeSet<String> = program.items.iter().filter_map(declared_name).filter(|(_, public)| *public).map(|(name, _)| name.to_string()).collect();
        for name in &names {
            *declared_in.entry(name.clone()).or_default() += 1;
        }
        modules.insert(module.join("::"), names);
    }
    for names in modules.values_mut() {
        names.retain(|name| declared_in[name] > 1);
    }
    modules
}

/// The modules at the top of the package's lib: those `lib.wj` declares `pub`, or without one every module file beside
/// the entry.
fn public_lib_modules(src_base: &Path, sources: &[(PathBuf, String)], programs: &[Program<'_>]) -> HashSet<String> {
    if let Some(lib) = sources.iter().position(|(file, _)| file == &src_base.join("lib.wj")) {
        let items = programs.get(lib).map_or(&[][..], |p| p.items.as_slice());
        let public = |item: &Item<'_>| match item {
            Item::Mod { name, is_public: true, .. } => Some(name.clone()),
            _ => None,
        };
        return items.iter().filter_map(public).collect();
    }
    let top = |file: &PathBuf| {
        let mut parts = file.strip_prefix(src_base).ok()?.iter();
        let first = Path::new(parts.next()?).with_extension("");
        first.to_str().map(str::to_string).filter(|name| name != "main")
    };
    sources.iter().filter_map(|(file, _)| top(file)).collect()
}

/// The crate name a bin entry imports its library by. A file build (`wj build runner.wj`) has the entry's directory as
/// its whole package: the generated Cargo.toml names the lib by `infer_project_name_from(<entry dir>)`, and the bin must
/// import that same name even when no manifest configures one.
fn entry_lib_name(src_base: &Path, base_path: &Path, config: &crate::compiler_config::CompilerConfig) -> Option<String> {
    crate::cargo_toml::infer_configured_package_name(src_base)
        .or_else(|| config.entry_use_paths_name_sibling_modules.then(|| crate::cargo_toml::infer_project_name_from(base_path)))
}

#[cfg(test)]
mod tests {
    use super::{bin_main_against_lib, BTreeSet, HashSet, PackageLib, SharedNames};

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn lib(modules: &[&str]) -> PackageLib {
        PackageLib { name: "app".to_string(), modules: set(modules), shared: SharedNames::new() }
    }

    fn against(main: &str, lib: &PackageLib) -> String {
        let out = bin_main_against_lib(main, lib, &set(&["main", "own"]));
        assert_eq!(bin_main_against_lib(&out, lib, &set(&["main", "own"])), out, "idempotent");
        out
    }

    #[test]
    fn bin_main_sees_the_lib_and_keeps_its_crate_paths() {
        let main = "#![allow(x)]\nuse crate::greet;\nfn main() {\n    crate::util::f();\n    util::g();\n}\n";
        let out = against(main, &lib(&[]));
        assert!(out.starts_with("#![allow(x)]\n#[allow(unused_imports)]\nuse app::*;\n"), "{out}");
        assert!(out.contains("use crate::greet;") && out.contains("crate::util::f();"), "{out}");
    }

    #[test]
    fn a_main_that_globs_its_own_module_takes_its_modules_from_the_lib() {
        let lib = lib(&["extra", "other"]);
        let main = "use extra::*;\nmod extra;\npub mod other;\nmod private;\nfn main() {}\n";
        let out = against(main, &lib);
        assert!(out.ends_with("use extra::*;\nuse app::extra;\npub use app::other;\nmod private;\nfn main() {}\n"), "{out}");
        let rooted = "use crate::extra::*;\nmod extra;\nfn main() {}\n";
        assert!(against(rooted, &lib).ends_with("use crate::extra::*;\nuse app::extra;\nfn main() {}\n"));
        // without a glob of its own the bin keeps its modules
        let named = "use extra::two;\nmod extra;\nfn main() {}\n";
        assert!(against(named, &lib).ends_with(named));
    }

    #[test]
    fn a_name_that_two_modules_share_is_written_out_for_the_one_that_main_globs() {
        let mut lib = lib(&["a", "b", "c"]);
        for (module, names) in [("a", ["get", "own", "low"]), ("b", ["get", "own", "low"]), ("c", ["low", "low", "low"])] {
            lib.shared.insert(module.to_string(), names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>());
        }
        let written = |main: &str| {
            let out = against(main, &lib);
            out.lines().filter(|l| l.starts_with("use ") && !l.contains('*') && !l.contains("app::")).map(|l| format!("{l}\n")).collect::<String>()
        };
        assert_eq!(written("use a::*;\nfn main() {}\n"), "use a::get;\nuse a::low;\n");
        assert_eq!(written("use crate::a::*;\nfn main() {}\n"), "use crate::a::get;\nuse crate::a::low;\n");
        // two globs of the program bring it: which one is meant stays the reader's question
        assert_eq!(written("use a::*;\nuse c::*;\nfn main() {}\n"), "use a::get;\n");
        // imported by name already
        assert_eq!(written("use a::*;\nuse b::{get, low};\nfn main() {}\n"), "use b::{get, low};\n");
        assert_eq!(
            written("use a::*;\nuse b::{x as get, y as low};\nfn main() {}\n"),
            "use b::{x as get, y as low};\n"
        );
        // must-fail: a path that only passes through a `get` (a module, or the name an alias renames) imports no `get`
        assert_eq!(
            written("use a::*;\nuse b::get::x;\nuse b::low as y;\nfn main() {}\n"),
            "use a::get;\nuse a::low;\nuse b::get::x;\nuse b::low as y;\n"
        );
    }

    #[test]
    fn a_use_binds_the_last_segment_or_the_alias_of_each_import() {
        use super::bound_names;
        assert_eq!(bound_names("a::get"), ["get"]);
        assert_eq!(bound_names("b::get::x"), ["x"]);
        assert_eq!(bound_names("get::y as z"), ["z"]);
        assert_eq!(bound_names("a::*"), Vec::<&str>::new());
        assert_eq!(
            bound_names("a::{b, c as d, e::{f, g::*}, self}"),
            ["b", "d", "f", "a"]
        );
    }
}
