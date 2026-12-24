//! Gates: the standard library the compiler offers and the interpreter's builtins agree, in the module-qualified
//! form programs use (`mime.APPLICATION_JSON`, `encoding.url_decode(..)`, `regex.find_all(..)`).
//!
//! 1. Every top-level `fn` / `const` declared in `std/<mod>.wj`, `std/<mod>/mod.wj` or a submodule file
//!    `std/<mod>/<sub>.wj` (as `<mod>::<sub>::<name>`) is registered in the
//!    interpreter registry as `"<mod>::<name>"` (a function or a constant), or is listed in
//!    `tests/data/std_interpreter_missing.txt`.
//! 2. The same for every public free function / constant reachable from a public module of the runtime crate (the
//!    module tree from `lib.rs`: `mod x;` files, nested `pub mod`s, `pub use` re-exports and globs), which is what
//!    compiled programs actually call (`std/regex.wj` does not even declare `find_all`), against
//!    `tests/data/runtime_interpreter_missing.txt`.
//!    Methods count too: every `fn` in an `impl <Type>` block of `std/` has an interpreter native under the type's own
//!    name (or, for a collection the interpreter holds as its own value kind, under that kind), or is listed in
//!    `tests/data/std_method_interpreter_missing.txt`.
//! 3. Qualified use works end to end: a constant read as `mod.NAME` and `mod::NAME` through the real interpreter,
//!    for every registered std module constant.
//!
//! The lists are ratchets: they may only shrink. A listed name that gains a builtin must be removed; a new
//! declaration without a builtin fails. (Arity is not checked: builtins take `&[Value]`.)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use windjammer::interpreter::builtins::{Kind, Registry};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Top-level `fn name` / `const NAME` of a source file (column 0, before any `#[cfg(test)]`).
fn top_level_names(src: &str, require_pub: bool) -> Vec<String> {
    let src = src.split("#[cfg(test)]").next().unwrap_or(src);
    let mut out = Vec::new();
    for line in src.lines() {
        let l = match line.strip_prefix("pub ") {
            Some(rest) => rest,
            None if require_pub => continue,
            None => line,
        };
        let l = l.strip_prefix("async ").unwrap_or(l);
        for kw in ["fn ", "const "] {
            if let Some(rest) = l.strip_prefix(kw) {
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if is_ident(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

fn std_module(stem: &str) -> &str {
    stem.strip_suffix("_mod").or_else(|| stem.strip_suffix("_runtime")).unwrap_or(stem)
}

/// The type an `impl` line of a std file is for: `impl<K, V> HashMap<K, V> {` is `HashMap`, `impl Drop for Lock {` is `Lock`.
fn impl_type(line: &str) -> Option<String> {
    let rest = line.strip_prefix("impl")?;
    let rest = match rest.strip_prefix('<') {
        Some(generics) => generics.split_once('>')?.1,
        None => rest.strip_prefix(' ')?,
    };
    let ty = rest
        .split_once(" for ")
        .map_or(rest, |(_, ty)| ty)
        .trim_start();
    let name: String = ty
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    is_ident(&name).then_some(name)
}

/// `Type::method` for each `fn` directly inside an `impl` block of a source file (the block opens and closes at column 0).
fn impl_methods(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut ty = None;
    for line in src.lines() {
        if line.starts_with("impl") {
            ty = impl_type(line);
        } else if line.starts_with('}') {
            ty = None;
        } else if let (Some(ty), Some(member)) = (&ty, line.strip_prefix("    ")) {
            let member = member.strip_prefix("pub ").unwrap_or(member);
            let member = member.strip_prefix("async ").unwrap_or(member);
            if let Some(rest) = member.strip_prefix("fn ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                out.push(format!("{ty}::{name}"));
            }
        }
    }
    out
}

/// `module::name` for everything `std/*.wj` and `std/*/mod.wj` declare.
fn declared_std() -> BTreeSet<String> {
    declared_in_std(|src| top_level_names(src, false))
}

/// `module::Type::method` for every method those files declare.
fn declared_std_methods() -> BTreeSet<String> {
    declared_in_std(impl_methods)
}

fn declared_in_std(names_of: impl Fn(&str) -> Vec<String>) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for e in fs::read_dir(root().join("std")).unwrap().flatten() {
        let p = e.path();
        let (module, file) = if p.is_dir() {
            (p.file_name().unwrap().to_string_lossy().to_string(), p.join("mod.wj"))
        } else if p.extension().is_some_and(|x| x == "wj") {
            (p.file_stem().unwrap().to_string_lossy().to_string(), p.clone())
        } else {
            continue;
        };
        if matches!(module.as_str(), "basic_test" | "test_simple") {
            continue;
        }
        if file.is_file() {
            for name in names_of(&fs::read_to_string(&file).unwrap()) {
                set.insert(format!("{module}::{name}"));
            }
        }
        // Submodules: every other `.wj` file in `std/<module>/` is `std::<module>::<file>` (`sync/atomic.wj`), also
        // when the parent module itself lives in a sibling `std/<module>.wj`.
        if p.is_dir() {
            for sub in fs::read_dir(&p).unwrap().flatten().map(|e| e.path()) {
                if sub.extension().is_some_and(|x| x == "wj") && sub.file_name().is_some_and(|n| n != "mod.wj") {
                    let sub_name = sub.file_stem().unwrap().to_string_lossy().to_string();
                    for name in names_of(&fs::read_to_string(&sub).unwrap()) {
                        set.insert(format!("{module}::{sub_name}::{name}"));
                    }
                }
            }
        }
    }
    set
}

/// Runtime modules that are test-framework, FFI-glue or developer-tooling internals rather than the
/// standard library programs import (the interpreter has its own `assert*` intrinsics and `@test` runner).
const NOT_PROGRAM_STD: &[&str] =
    &["bench", "contracts", "doc_test", "ffi", "fixtures", "mock", "mock_function", "mock_interface", "property", "setup_teardown", "test", "test_output", "testing", "timeout"];

/// Runtime functions that exist for compiled programs only: they take Rust closures or generic journal types, so no
/// interpreter builtin can mirror them. The interpreter implements the same semantics natively (src/interpreter/durable_rt.rs,
/// gated by tests/effect_durable_test.rs and the compiled-journal differential). `task::*` are the lowering targets of the
/// ADR-0004 syntax (`spawn`, `async`, `select`, the scheduler's local queue): the interpreter runs the syntax itself
/// (src/interpreter/sched.rs, tests/conformance/concurrency/), and no program names these functions.
const COMPILED_ONLY: &[&str] = &["caps::open_write", "caps::entry_op", "caps::rename", "caps::copy", "caps::dir_all", "durable::run", "durable::step", "durable::step_read", "durable::to_json", "task::local", "task::run_pending_local", "task::select", "task::spawn"];

/// Runtime top-level modules that are implementation cores or platform glue, not a surface programs import: their
/// public face is the sibling module (`caps`, `durable`, `net`/`http`, `cap`, `fs`, ...), which re-exports or wraps them.
/// The `*_core` modules are compiled into the interpreter by `#[path]`: one body for both engines.
const INTERNAL_RUNTIME_MODULES: &[&str] = &[
    "platform",
    "profiling",
    "caps_core",
    "durable_core",
    "http_core",
    "mime_core",
    "net_core",
    "process_core",
    "url_core",
];

/// Lowercase names a `pub use` of an external crate brings in that are modules, not functions (`std::sync::atomic`).
/// Rust naming decides the rest of an external leaf (its declaration is outside this tree): `snake_case` is a
/// function, `SCREAMING_CASE` a constant, anything else a type (not a function or constant, so out of scope here).
const EXTERNAL_MODULE_REEXPORTS: &[&str] = &["atomic", "mpsc"];

/// One module of the runtime crate's module tree, resolved from `lib.rs` through `mod x;` declarations.
#[derive(Default)]
struct RtModule {
    /// Public free fns / consts declared here or brought in by a `pub use`.
    names: BTreeSet<String>,
    /// Child modules by name: (is `pub`, path from the crate root).
    children: BTreeMap<String, (bool, Vec<String>)>,
    /// `pub use` declarations still to resolve: (path segments, alias or None, is glob).
    uses: Vec<(Vec<String>, Option<String>, bool)>,
}

fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("cfg") && a.meta.require_list().is_ok_and(|l| l.tokens.to_string().split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == "test")))
}

fn is_pub(v: &syn::Visibility) -> bool {
    matches!(v, syn::Visibility::Public(_))
}

fn flatten_use(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<(Vec<String>, Option<String>, bool)>) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            flatten_use(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let mut path = prefix.clone();
            path.push(n.ident.to_string());
            out.push((path, None, false));
        }
        syn::UseTree::Rename(r) => {
            let mut path = prefix.clone();
            path.push(r.ident.to_string());
            out.push((path, Some(r.rename.to_string()), false));
        }
        syn::UseTree::Glob(_) => out.push((prefix.clone(), None, true)),
        syn::UseTree::Group(g) => {
            for t in &g.items {
                flatten_use(t, prefix, out);
            }
        }
    }
}

/// Parse `file` (and, recursively, its `mod x;` children) into `mods`, keyed by module path from the crate root.
fn load_rt_module(mods: &mut BTreeMap<Vec<String>, RtModule>, path: Vec<String>, file: &Path, child_dir: &Path) {
    let src = fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let ast = syn::parse_file(&src).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let mut m = RtModule::default();
    let mut pending_children = Vec::new();
    for item in &ast.items {
        match item {
            syn::Item::Fn(f) if is_pub(&f.vis) && !is_cfg_test(&f.attrs) => {
                m.names.insert(f.sig.ident.to_string());
            }
            syn::Item::Const(c) if is_pub(&c.vis) && !is_cfg_test(&c.attrs) => {
                m.names.insert(c.ident.to_string());
            }
            syn::Item::Use(u) if is_pub(&u.vis) && !is_cfg_test(&u.attrs) => {
                flatten_use(&u.tree, &mut Vec::new(), &mut m.uses);
            }
            syn::Item::Mod(md) if md.content.is_none() && !is_cfg_test(&md.attrs) => {
                let name = md.ident.to_string();
                let mut child_path = path.clone();
                child_path.push(name.clone());
                m.children.insert(name.clone(), (is_pub(&md.vis), child_path.clone()));
                pending_children.push((name, child_path));
            }
            _ => {}
        }
    }
    mods.insert(path, m);
    for (name, child_path) in pending_children {
        let flat = child_dir.join(format!("{name}.rs"));
        let nested = child_dir.join(&name).join("mod.rs");
        if flat.is_file() {
            load_rt_module(mods, child_path, &flat, &child_dir.join(&name));
        } else if nested.is_file() {
            load_rt_module(mods, child_path, &nested, &child_dir.join(&name));
        } else {
            panic!("module `{name}` declared in {} has neither {} nor {}", file.display(), flat.display(), nested.display());
        }
    }
}

/// Resolve every `pub use` to the declarations it exports, to a fixpoint (a glob can re-export another re-export).
fn resolve_rt_uses(mods: &mut BTreeMap<Vec<String>, RtModule>) {
    loop {
        let mut added: Vec<(Vec<String>, String)> = Vec::new();
        for (here, m) in mods.iter() {
            for (use_path, alias, glob) in &m.uses {
                let mut segs: &[String] = use_path;
                let mut cur: Vec<String>;
                match segs.first().map(String::as_str) {
                    Some("crate") => {
                        cur = Vec::new();
                        segs = &segs[1..];
                    }
                    Some("self") => {
                        cur = here.clone();
                        segs = &segs[1..];
                    }
                    Some("super") => {
                        cur = here.clone();
                        while segs.first().is_some_and(|s| s == "super") {
                            cur.pop();
                            segs = &segs[1..];
                        }
                    }
                    Some(first) if m.children.contains_key(first) => cur = here.clone(),
                    _ => {
                        // External crate (`std`, `serde_json`, `regex`, ..): the declaration is outside this tree.
                        if !glob {
                            let leaf = use_path.last().unwrap();
                            let is_fn_or_const = leaf.chars().next().is_some_and(|c| c.is_lowercase())
                                || (leaf.len() > 1 && leaf.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'));
                            if use_path.len() > 1 && is_fn_or_const && !EXTERNAL_MODULE_REEXPORTS.contains(&leaf.as_str()) {
                                added.push((here.clone(), alias.clone().unwrap_or_else(|| leaf.clone())));
                            }
                        }
                        continue;
                    }
                }
                let (target_mod, leaf): (&[String], Option<&String>) = if *glob { (segs, None) } else { (&segs[..segs.len() - 1], segs.last()) };
                cur.extend(target_mod.iter().cloned());
                let Some(tm) = mods.get(&cur) else { continue };
                match leaf {
                    None => {
                        for n in &tm.names {
                            added.push((here.clone(), n.clone()));
                        }
                    }
                    Some(l) if tm.names.contains(l) => added.push((here.clone(), alias.clone().unwrap_or_else(|| l.clone()))),
                    Some(_) => {}
                }
            }
        }
        let mut changed = false;
        for (at, n) in added {
            changed |= mods.get_mut(&at).unwrap().names.insert(n);
        }
        if !changed {
            break;
        }
    }
}

/// Every name a module exports as `<prefix>::<name>`, descending into child modules only when they are `pub`.
fn emit_rt_names(mods: &BTreeMap<Vec<String>, RtModule>, path: &[String], prefix: &str, out: &mut BTreeSet<String>) {
    let m = &mods[path];
    for n in &m.names {
        out.insert(format!("{prefix}::{n}"));
    }
    for (name, (public, child_path)) in &m.children {
        if *public {
            emit_rt_names(mods, child_path, &format!("{prefix}::{name}"), out);
        }
    }
}

/// `module::name` for every public free function / constant reachable from a public module of the runtime crate,
/// resolved from the module tree (`mod x;` declarations from `lib.rs`, nested `pub mod`s, `pub use` re-exports
/// including globs), never by matching text. Nested public modules are `module::sub::name`.
fn declared_runtime() -> BTreeSet<String> {
    let src_dir = root().join("crates/windjammer-runtime/src");
    let mut mods = BTreeMap::new();
    load_rt_module(&mut mods, Vec::new(), &src_dir.join("lib.rs"), &src_dir);
    resolve_rt_uses(&mut mods);
    let mut set = BTreeSet::new();
    for (name, (public, child_path)) in &mods[&Vec::<String>::new()].children {
        if !*public || INTERNAL_RUNTIME_MODULES.contains(&name.as_str()) || NOT_PROGRAM_STD.contains(&std_module(name)) {
            continue;
        }
        let mut names = BTreeSet::new();
        emit_rt_names(&mods, child_path, std_module(name), &mut names);
        set.extend(names.into_iter().filter(|n| !COMPILED_ONLY.contains(&n.as_str())));
    }
    set
}

fn read_list(path: &Path) -> BTreeSet<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn missing_from(registry: &Registry, declared: &BTreeSet<String>) -> BTreeSet<String> {
    declared.iter().filter(|d| !registry.has_function(d) && registry.constant(d).is_none()).cloned().collect()
}

/// Is `module::Type::method` something the interpreter can run: a native of the type, an associated function under the
/// type's path, or a method of the value kind the interpreter holds that collection as? `std::cap`'s values are `CapFs`,
/// `CapNet`, ... in the interpreter, because `Fs` and `Net` are also module names.
fn has_std_method(registry: &Registry, declared: &str) -> bool {
    let mut parts = declared.rsplit("::");
    let (method, ty) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let cap = format!("Cap{ty}");
    let native_ty = if declared.starts_with("cap::") {
        cap.as_str()
    } else {
        ty
    };
    let kind = match ty {
        "HashMap" | "BTreeMap" | "Map" | "OrderedMap" => Some(Kind::Map),
        "HashSet" | "BTreeSet" | "OrderedSet" => Some(Kind::Set),
        "VecDeque" => Some(Kind::Vec),
        "AtomicI64" => Some(Kind::Cell),
        _ => None,
    };
    registry.native_method(native_ty, method).is_some()
        || registry.has_function(&format!("{ty}::{method}"))
        || kind.is_some_and(|k| registry.has_method(k, method))
}

fn check_ratchet(declared: BTreeSet<String>, list: &str, header: &str, what: &str) {
    let missing = missing_from(&Registry::standard(), &declared);
    check_missing(missing, list, header, what);
}

fn check_missing(missing: BTreeSet<String>, list: &str, header: &str, what: &str) {
    let list_path = root().join("tests/data").join(list);
    if std::env::var("WJ_UPDATE_STD_GATE").is_ok() {
        fs::write(&list_path, format!("{header}{}\n", missing.iter().cloned().collect::<Vec<_>>().join("\n"))).unwrap();
        return;
    }
    let allowed = read_list(&list_path);
    let new_missing: Vec<_> = missing.difference(&allowed).collect();
    let now_present: Vec<_> = allowed.difference(&missing).collect();
    assert!(new_missing.is_empty(), "{what} the interpreter lacks (add builtins, do not grow {list}): {new_missing:?}");
    assert!(now_present.is_empty(), "now implemented or no longer declared; delete from tests/data/{list}: {now_present:?}");
}

#[test]
fn std_declarations_and_interpreter_builtins_agree() {
    check_ratchet(
        declared_std(),
        "std_interpreter_missing.txt",
        "# std/<mod>.wj and std/<mod>/mod.wj top-level fns and consts with no interpreter builtin. Ratchet: only shrinks.\n# Regenerate: WJ_UPDATE_STD_GATE=1 cargo test --test all std_interpreter_agreement\n",
        "std declares names",
    );
}

#[test]
fn std_methods_and_interpreter_natives_agree() {
    let registry = Registry::standard();
    let missing = declared_std_methods()
        .into_iter()
        .filter(|m| !has_std_method(&registry, m))
        .collect();
    check_missing(
        missing,
        "std_method_interpreter_missing.txt",
        "# Methods of std/ `impl` blocks (as `module::Type::method`) with no interpreter native. Ratchet: only shrinks.\n# Regenerate: WJ_UPDATE_STD_GATE=1 cargo test --test all std_interpreter_agreement\n",
        "std declares methods",
    );
}

#[test]
fn runtime_public_functions_and_interpreter_builtins_agree() {
    check_ratchet(
        declared_runtime(),
        "runtime_interpreter_missing.txt",
        "# windjammer-runtime public free fns and consts (as `module::name`) with no interpreter builtin. Ratchet: only shrinks.\n# Regenerate: WJ_UPDATE_STD_GATE=1 cargo test --test all std_interpreter_agreement\n",
        "the runtime exports names",
    );
}

/// Every standard-library module constant reads the same through `mod.NAME` and `mod::NAME` in a program.
#[test]
fn module_constants_are_readable_in_qualified_form() {
    let registry = Registry::standard();
    let names: Vec<String> = declared_std()
        .into_iter()
        .filter(|d| d.rsplit_once("::").unwrap().1.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .filter(|d| registry.constant(d).is_some())
        .collect();
    assert!(names.len() > 20, "expected the mime and math constants, found {}", names.len());
    let modules: BTreeSet<&str> = names.iter().map(|n| n.split_once("::").unwrap().0).collect();
    let mut src = String::new();
    for m in &modules {
        src.push_str(&format!("use std::{m}\n"));
    }
    src.push_str("\nfn main() {\n");
    for n in &names {
        let (m, c) = n.split_once("::").unwrap();
        src.push_str(&format!("    assert_eq(\"${{{m}.{c}}}\", \"${{{m}::{c}}}\")\n"));
    }
    src.push_str("    println(\"ok\")\n}\n");
    let dir = tempfile::TempDir::new().unwrap();
    let f = dir.path().join("prog.wj");
    fs::write(&f, src).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj")).args(["run", "--interpret"]).arg(&f).current_dir(dir.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ok\n", "{}", String::from_utf8_lossy(&o.stderr));
}

// ---- unimplemented std functions stop the program; they never evaluate to nothing -----------------------------

/// Every name on the shrink-only lists, i.e. everything the standard library declares that the interpreter
/// cannot run. The two gates above keep the lists exact, so no minimum size is asserted: they may reach zero.
fn allowlisted() -> BTreeSet<String> {
    let mut all = read_list(&root().join("tests/data/std_interpreter_missing.txt"));
    all.extend(read_list(&root().join("tests/data/runtime_interpreter_missing.txt")));
    all
}

/// Run `fn main` calling `call` (after `use std::<module>`) through `wj run --interpret`.
/// Returns (stdout, stderr, exit code).
fn run_call(module: &str, call: &str) -> (String, String, i32) {
    let dir = tempfile::TempDir::new().unwrap();
    let f = dir.path().join("prog.wj");
    fs::write(&f, format!("use std::{module}\n\nfn main() {{\n    println(\"before\")\n    let r = {call}\n    println(\"after\")\n}}\n")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--interpret"])
        .arg(&f)
        .current_dir(dir.path())
        .env("WJ_NO_STALE_WARN", "1")
        .output()
        .unwrap();
    (String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string(), o.status.code().unwrap_or(-1))
}

/// Names that collide with a type keyword, so `module::name()` does not parse (the dot form is still checked).
const NOT_WRITABLE_AS_PATH: &[&str] = &["json::string"];

/// Calling an allowlisted (unimplemented) std function in any spelling stops before the next statement runs, so the call
/// cannot have evaluated to a silent `None`/unit (the stale-binary bug this gate exists for). A function std declares but
/// the interpreter lacks stops at run time with exit status 2 ("not implemented by the interpreter"); a name std's surface
/// does not declare (`io::read_all`) is refused earlier, by `wj check`, as WJ0006 (exit 1) naming the function.
#[test]
fn calling_an_unimplemented_std_function_stops_with_exit_2() {
    // The allowlists must equal what is really missing (declared by std or the runtime, absent from the registry), so
    // an empty list can only mean nothing is missing, not that the lists were emptied: the gate cannot pass vacuously.
    let mut declared = declared_std();
    declared.extend(declared_runtime());
    let missing = missing_from(&Registry::standard(), &declared);
    assert_eq!(allowlisted(), missing, "the allowlists differ from the names std/the runtime declare and the interpreter lacks");
    let names: Vec<String> = allowlisted().into_iter().collect();
    let failures = std::sync::Mutex::new(Vec::new());
    let run_time_stops = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for chunk in names.chunks(names.len().div_ceil(4).max(1)) {
            let (failures, run_time_stops) = (&failures, &run_time_stops);
            s.spawn(move || {
                for n in chunk {
                    let (m, f) = n.split_once("::").unwrap();
                    for (form, call) in [("path", format!("{m}::{f}()")), ("dot", format!("{m}.{f}()"))] {
                        if form == "path" && NOT_WRITABLE_AS_PATH.contains(&n.as_str()) {
                            continue;
                        }
                        let (out, err, code) = run_call(m, &call);
                        // `wj check` may reject a name the runtime exports but std/*.wj never declares (WJ0036): also a stop
                        // ... and WJ0002 ("cannot find function in std::module", exit 1) is the same stop for a name std/*.wj does not declare
                        // (`async::sleep` is a runtime-only async fn; std/async.wj offers `sleep_ms`): the call never reaches the interpreter.
                        let stopped_by_check = code == 1 && err.contains("[WJ0002]") && err.contains("cannot find function");
                        // ... and a name the std surface does not declare at all (`io::read_all`) is WJ0006 at check time (exit 1),
                        // naming the function: the certain error is caught before anything runs
                        let stopped_by_surface = code == 1 && err.contains("[WJ0006]") && err.contains(&format!("declares no `{f}`"));
                        let stopped_at_run = code == 2 && (err.contains("not implemented by the interpreter") || err.contains("[WJ0036]"));
                        if stopped_at_run {
                            run_time_stops.lock().unwrap().push(n.clone());
                        }
                        let ok = (stopped_at_run || stopped_by_check || stopped_by_surface) && !out.contains("after");
                        if !ok {
                            failures.lock().unwrap().push(format!("{n} ({form}): exit {code}, stdout {out:?}, stderr {:?}", err.lines().next().unwrap_or("")));
                        }
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{} unimplemented std calls did not stop before the next statement:\n{}", failures.len(), failures.join("\n"));
    // a function std declares but the interpreter does not implement can only be found when it is called: those still stop at run time
    let run_time = run_time_stops.into_inner().unwrap();
    assert!(!run_time.is_empty(), "no allowlisted std call stops at run time (exit 2) any more: the run-time stop is unproven");
}

/// The oracle for the gate above: an implemented function in the same spelling does run to completion.
#[test]
fn an_implemented_std_function_still_runs_in_both_spellings() {
    for call in ["math::sqrt(4.0)", "math.sqrt(4.0)"] {
        let (out, err, code) = run_call("math", call);
        assert_eq!((out.as_str(), code), ("before\nafter\n", 0), "{call}: {err}");
    }
}
