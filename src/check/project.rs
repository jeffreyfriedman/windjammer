//! Whole-project phases: name resolution, semantic checks, analyzer, numeric inference, IR.

use super::file_cache::FileMemo;
use crate::ir::stdlib_tables::StdlibTables;
use super::front::Parsed;
use super::locate::Locator;
use super::semantic::{self, FileInput, Index};
use crate::diagnostics::{convert, Applicability, Diagnostic, Edit, Fix, SourceIndex};
use crate::resolve::{self, DefKind, DiagnosticKind, ParsedFile, Reason, Res};
use std::collections::HashMap;
use std::path::Path;

/// GPU shader files (`@vertex` / `@fragment` / `@compute`) use WGSL built-ins and are compiled by
/// the shader pipeline, not the Rust one; the build skips them and so do the semantic checks.
pub(super) fn is_shader(p: &Parsed) -> bool {
    is_shader_program(&p.program)
}

/// `is_shader` of a program that is already parsed.
pub(super) fn is_shader_program(program: &crate::parser::Program<'_>) -> bool {
    program.items.iter().any(|i| match i {
        crate::parser::Item::Function { decl, .. } => decl
            .decorators
            .iter()
            .any(|d| matches!(d.name.as_str(), "vertex" | "fragment" | "compute")),
        _ => false,
    })
}

/// Heads of qualified paths that name standard-library modules the compiler resolves without a declaration here.
const STD_LIKE_HEADS: &[&str] = &["io", "thread", "mem", "cmp", "fmt", "iter", "ops", "str", "char", "slice", "ptr", "sync", "hash", "convert", "num", "ffi", "os", "mpsc", "atomic", "rc", "cell", "boxed", "vec", "string", "option", "result", "default", "marker", "any", "borrow", "error", "future", "pin", "task", "alloc", "array", "ascii", "panic", "primitive", "prelude", "usize", "isize", "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "f32", "f64", "bool", "wj", "windjammer"];

/// Names of the dependencies in the nearest `wj.toml` (`-` written as `_`, as a path names them).
pub(crate) use crate::project_paths::manifest_dependency_names;

fn manifest_deps(root: &Path) -> std::collections::HashSet<String> {
    manifest_dependency_names(root)
}

/// Can the file bind a name at all (a parameter, a `let`, a `for` or `match` pattern, a closure parameter)? A local
/// changed without `mut` (WJ0051) needs a binding, so a program without one skips that analysis (an IR pipeline
/// over the whole program: 17M of a 121M `hello` run). The text test can only say yes too often (a `let` in a
/// string or a comment), never too rarely.
pub(super) fn has_bindings(p: &Parsed) -> bool {
    fn items(list: &[crate::parser::Item<'_>]) -> bool {
        use crate::parser::Item;
        list.iter().any(|i| match i {
            Item::Function { decl, .. } => !decl.parameters.is_empty(),
            Item::Mod { items: inner, .. } => items(inner),
            Item::Struct { .. } | Item::Enum { .. } | Item::Use { .. } | Item::Const { .. } | Item::Static { .. } | Item::TypeAlias { .. } | Item::BoundAlias { .. } => false,
            _ => true,
        })
    }
    ["let", "for", "match", "|"].iter().any(|w| p.text.contains(w)) || items(&p.program.items)
}

/// A file with nothing the generated Rust could reject: no binding (so nothing is moved, WJ0007), and only functions
/// without parameters or a return type, no method call, field, index or cast (so no two typed values meet: the width
/// and string families of WJ0003). Such a file (`hello`) is not generated to Rust for the move and width predictions,
/// which cost more than the rest of its check (26.6M of a 104.6M run). The text test errs only toward generating.
fn nothing_to_predict(p: &Parsed) -> bool {
    use crate::parser::Item;
    let plain_fns = p.program.items.iter().all(|i| match i {
        Item::Function { decl, .. } => decl.parameters.is_empty() && decl.return_type.is_none(),
        Item::Use { .. } => true,
        _ => false,
    });
    plain_fns && !has_bindings(p) && !["." , "[", " as "].iter().any(|w| p.text.contains(w))
}

/// `memo`: per-file reuse of the analysis phase (`file_cache.rs`); `None` computes everything.
pub fn run(root: &Path, all: &[Parsed], out: &mut Vec<Diagnostic>, mut memo: Option<&mut FileMemo>) {
    let parsed: Vec<&Parsed> = all.iter().filter(|p| !is_shader(p)).collect();
    let parsed = parsed.as_slice();
    let by_file: HashMap<String, &Parsed> = parsed.iter().map(|p| (p.file.clone(), *p)).collect();
    let resolved = resolve_phase(root, parsed, &by_file, out);
    crate::debug_env::phase("check-resolve");
    super::effects::run(root, parsed, &by_file, out);
    crate::debug_env::phase("check-effects");
    // ADR-0009: untrusted data reaching a command, a file path or SQL text (WJ0173), over the whole program
    super::taint::run(root, parsed, &by_file, out);
    crate::debug_env::phase("check-taint");
    let programs: Vec<_> = parsed.iter().map(|p| &p.program).collect();
    let idx = Index::build(&programs, &resolved.collected);
    crate::debug_env::phase("check-calls-index");
    // ADR-0026: calls into Rust crates checked against `rust/<crate>.wji`
    let manifest_dir = super::effects::manifest_path(root).and_then(|m| m.parent().map(std::path::Path::to_path_buf));
    let crates = manifest_dir.as_deref().map(crate::package::rust_surface::load).unwrap_or_default();
    crate::debug_env::phase("check-calls-crates");
    super::rust_calls::run(&crates, &idx, parsed, out);
    crate::debug_env::phase("check-calls-rust");
    // a call to a function a std module does not provide (`strings.index_of`)
    super::std_calls::run(root, parsed, out);
    super::std_calls::dependency_refusals(root, out);
    crate::debug_env::phase("check-calls-std");
    // a `match` whose arms name the other wrapper's variants (`Some` against a `Result`)
    super::match_variants::run(parsed, &idx, out);
    // a `for` loop over a value whose declared type has no iteration protocol (WJ0210)
    super::for_iterable::run(parsed, &idx, out);
    if let Some(dir) = &manifest_dir {
        super::rust_surface_health::run(dir, &crates, out);
    }
    crate::debug_env::phase("check-calls");
    for p in parsed {
        semantic::check_file(
            &idx,
            &FileInput { file: &p.file, text: &p.text, items: &p.program.items },
            out,
        );
    }
    crate::debug_env::phase("check-semantic");
    // One analysis of each file for every consumer below (`program_analysis`).
    let session = crate::program_analysis::ProgramAnalysis::new(super::analysis_mode());
    // Session-shared stdlib tables, computed on the first analysis that is not reused from the memo.
    let tables = std::cell::OnceCell::new();
    // ADR-0002: local bindings changed without `mut` (WJ0051), over the whole program at once
    if parsed.iter().any(|p| has_bindings(p)) {
        let t = tables.get_or_init(|| std::sync::Arc::new(StdlibTables::load_or_compute())).clone();
        crate::debug_env::phase("check-tables");
        out.extend(super::local_mut::run(parsed, t, &session, Some(root)));
    }
    crate::debug_env::phase("check-local-mut");
    for p in parsed {
        // A file that already has errors would only add cascading analyzer noise.
        let has_errors = out
            .iter()
            .any(|d| d.is_error() && d.primary_span.as_ref().is_some_and(|s| s.file == p.file));
        if !has_errors {
            let reused = memo.as_mut().and_then(|m| m.get(&p.file, &p.text));
            let found = reused.unwrap_or_else(|| {
                let d = analysis_phase(p, tables.get_or_init(|| std::sync::Arc::new(StdlibTables::load_or_compute())).clone(), &session);
                if let Some(m) = memo.as_mut() {
                    m.put(&p.file, &p.text, &d);
                }
                d
            });
            out.extend(found);
        }
    }
}

/// The module path of every file: where the program puts it when a file is checked (`placement.rs`), else relative to the
/// package's source root (`src/shapes.wj` is module `shapes` whether the check starts at the package root or at `src`).
fn module_paths(
    root: &Path,
    base: &Path,
    files: &[(&Path, &crate::parser::Program<'static>)],
) -> Vec<Vec<String>> {
    super::placement::module_paths(root, files).unwrap_or_else(|| {
        files
            .iter()
            .map(|(file, _)| resolve::module_path_from_file(base, file))
            .collect()
    })
}

/// Name resolution of every file, the directory the modules are found in, and the files' module paths.
fn resolve_files<'a>(root: &Path, parsed: &[&'a Parsed]) -> (resolve::ResolvedProgram<'a>, std::path::PathBuf, Vec<Vec<String>>) {
    let files: Vec<(&Path, &'a crate::parser::Program<'static>)> = parsed
        .iter()
        .map(|p| (Path::new(&p.file), &p.program))
        .collect();
    resolve_programs(root, &files)
}

/// `resolve_files` over programs that are already parsed (the files' paths with their programs).
fn resolve_programs<'a>(
    root: &Path,
    files: &[(&Path, &'a crate::parser::Program<'static>)],
) -> (
    resolve::ResolvedProgram<'a>,
    std::path::PathBuf,
    Vec<Vec<String>>,
) {
    let package_src = root.join("src");
    let base = if root.is_file() {
        root.parent().unwrap_or(root)
    } else if root.join(crate::module_system::project::MANIFEST).is_file() && package_src.is_dir() {
        package_src.as_path()
    } else {
        root
    };
    let paths = module_paths(root, base, files);
    let inputs: Vec<ParsedFile<'_>> =
        files
            .iter()
            .zip(&paths)
            .map(|((file, program), module)| {
                ParsedFile::new(module.clone(), file.to_path_buf(), *program)
            })
            .collect();
    (resolve::resolve_program(&inputs), base.to_path_buf(), paths)
}

/// Where every bare import of the program at `root` starts, by the resolution `wj check` runs (files named canonically).
pub(super) fn import_starts(
    root: &Path,
    files: &[(&Path, &crate::parser::Program<'static>)],
) -> resolve::ImportStarts {
    let (r, _, _) = resolve_programs(root, files);
    resolve::import_starts(&r, &manifest_deps(root))
        .renamed(|f| f.canonicalize().unwrap_or_else(|_| f.to_path_buf()))
}

/// Is some inherent `impl` in `items` on a type the file does not declare (a method a package may add to another's type)?
fn extends_a_type(items: &[crate::parser::Item<'_>]) -> bool {
    use crate::parser::Item;
    let declared: Vec<&str> = items
        .iter()
        .filter_map(|i| match i {
            Item::Struct { decl, .. } => Some(decl.name.as_str()),
            Item::Enum { decl, .. } => Some(decl.name.as_str()),
            _ => None,
        })
        .collect();
    items.iter().any(|i| match i {
        Item::Impl { block, .. } => {
            block.trait_name.is_none() && !declared.contains(&resolve_base_type(&block.type_name))
        }
        Item::Mod { items: inner, .. } => extends_a_type(inner),
        _ => false,
    })
}

fn resolve_base_type(t: &str) -> &str {
    let head = t.split('<').next().unwrap_or(t).trim();
    head.rsplit("::").next().unwrap_or(head)
}

/// WJ0223 and WJ0015 from the extension rule (`resolve::ExtensionCall`): a method call that the methods two imported
/// packages add to another package's type both answer, or that only a package the module does not import answers. The
/// types and the extending impls live in the dependencies, so they are resolved with the program, mounted as crates (the
/// interpreter's loader resolves the same program and refuses the same calls).
fn extension_call_diagnostics(
    root: &Path,
    parsed: &[&Parsed],
    paths: &[Vec<String>],
    out: &mut Vec<Diagnostic>,
) {
    let Some(dir) =
        super::effects::manifest_path(root).and_then(|m| m.parent().map(Path::to_path_buf))
    else {
        return;
    };
    if manifest_deps(root).is_empty() {
        return;
    }
    let deps = super::dep_sources::load(&dir);
    let dep_extends = deps
        .iter()
        .flat_map(|d| &d.files)
        .any(|f| extends_a_type(&f.program.items));
    if !dep_extends && !parsed.iter().any(|p| extends_a_type(&p.program.items)) {
        return;
    }
    let mut inputs: Vec<ParsedFile<'_>> = parsed
        .iter()
        .zip(paths)
        .map(|(p, module)| {
            ParsedFile::new(module.clone(), Path::new(&p.file).to_path_buf(), &p.program)
        })
        .collect();
    inputs.extend(
        deps.iter()
            .flat_map(|d| &d.files)
            .map(|f| ParsedFile::new(f.module_path.clone(), f.file.clone(), f.program)),
    );
    let names: Vec<String> = deps.iter().map(|d| d.name.clone()).collect();
    let own = crate::module_system::project::own_lib_name(&dir);
    let r = resolve::resolve_program_named(&inputs, &names, own.as_deref());
    for x in &r.extension_calls {
        // a call inside a dependency is that package's own check's to report
        let Some((p, ns)) = parsed
            .iter()
            .find_map(|p| p.parser.span_snapshot().expr_at(x.key.0).map(|ns| (p, ns)))
        else {
            continue;
        };
        let (code, label) = match x.kind {
            resolve::ExtensionCallKind::Ambiguous => {
                ("WJ0223", "more than one imported package adds this method")
            }
            resolve::ExtensionCallKind::NotImported => {
                ("WJ0015", "added by a package this module does not import")
            }
        };
        let ix = SourceIndex::new(p.file.clone(), &p.text);
        out.push(
            Diagnostic::error(code, x.message())
                .at(ix.span(ns.byte_start, ns.byte_end).with_label(label))
                .with_help(x.help()),
        );
    }
}

/// `use state_model` where nothing is named `state_model`: no module of the program, no module file beside the
/// importing file or in the package, no standard-library module, no declared dependency. (A qualified `use
/// axum::Router` can name a Rust crate the program's `wj.toml` does not list; a bare module import cannot.)
fn missing_module_imports(root: &Path, parsed: &[&Parsed], by_file: &HashMap<String, &Parsed>, r: &resolve::ResolvedProgram<'_>, base: &Path, out: &mut Vec<Diagnostic>) {
    let deps = manifest_deps(root);
    let mut modules: Vec<String> = r.defs().iter().filter(|d| matches!(d.kind, DefKind::Module)).map(|d| d.name.clone()).filter(|n| !n.is_empty()).collect();
    modules.sort();
    modules.dedup();
    let on_disk = |dir: &Path, name: &str| dir.join(format!("{name}.wj")).is_file() || dir.join(name).join("mod.wj").is_file() || dir.join(name).is_dir();
    for scope in r.collected.modules.values() {
        for u in &scope.uses {
            let [head] = u.segments.as_slice() else { continue };
            let Some(loc) = &u.location else { continue };
            let known = matches!(head.as_str(), "self" | "super" | "crate")
                || super::semantic::is_std_name(head)
                || STD_LIKE_HEADS.contains(&head.as_str())
                || deps.contains(head)
                || manifest_deps(&loc.file).contains(head)
                || modules.iter().any(|m| m == head)
                || loc.file.parent().is_some_and(|d| on_disk(d, head))
                || on_disk(base, head);
            if known {
                continue;
            }
            let mut d = Diagnostic::error("WJ0006", format!("unresolved import `{head}`: no module named `{head}`"));
            if let Some(p) = by_file.get(loc.file.to_string_lossy().as_ref()) {
                let ix = SourceIndex::new(p.file.clone(), &p.text);
                let sl = Some(loc.clone());
                if let Some(sp) = Locator::new(&ix).word(&sl, head) {
                    d = d.at(sp.with_label("no such module"));
                }
            }
            let near = modules
                .iter()
                .chain(deps.iter())
                .map(|m| (crate::fuzzy_matcher::levenshtein_distance(head, m), m))
                .filter(|(dist, _)| *dist <= (head.len() / 3).clamp(1, 3))
                .min_by_key(|(dist, m)| (*dist, (*m).clone()));
            d = match near {
                Some((_, m)) => d.with_help(format!("a module with a similar name exists: `{m}`")),
                None if modules.is_empty() => d.with_help("create the module file beside this one, or declare the crate under [dependencies] in wj.toml"),
                None => d.with_help(format!("modules here: {}; or declare a crate under [dependencies] in wj.toml", modules.iter().take(8).cloned().collect::<Vec<_>>().join(", "))),
            };
            out.push(d);
        }
    }
    // `std::caps` (internal) under any spelling, here or in a dependency; `use std::<name>` std does not have
    super::internal_std::run(root, parsed, true, out);
}

/// Only the unresolved bare module imports of the program at these files (`wj build` and `wj run` stop on them).
pub(super) fn module_imports_only(root: &Path, all: &[Parsed]) -> Vec<Diagnostic> {
    let parsed: Vec<&Parsed> = all.iter().filter(|p| !is_shader(p)).collect();
    let by_file: HashMap<String, &Parsed> = parsed.iter().map(|p| (p.file.clone(), *p)).collect();
    let (r, base, _) = resolve_files(root, &parsed);
    let mut out = Vec::new();
    missing_module_imports(root, &parsed, &by_file, &r, &base, &mut out);
    out
}

/// Only the WJ0035 diagnostics (an iterator used as a list, ADR-0039 decision H) of the program at these files: the
/// semantic check `wj check` runs, filtered, so `wj build` reports exactly what `wj check` reports.
pub(super) fn iterator_as_list_only(root: &Path, all: &[Parsed]) -> Vec<Diagnostic> {
    let parsed: Vec<&Parsed> = all.iter().filter(|p| !is_shader(p)).collect();
    let idx = semantic_index(root, &parsed);
    let mut out = Vec::new();
    for p in &parsed {
        semantic::check_file(&idx, &FileInput { file: &p.file, text: &p.text, items: &p.program.items }, &mut out);
    }
    out.retain(|d| d.code == "WJ0035");
    out
}

/// WJ0210 only (what `wj build` runs before generating code).
pub(super) fn for_iterable_only(root: &Path, all: &[Parsed]) -> Vec<Diagnostic> {
    let parsed: Vec<&Parsed> = all.iter().filter(|p| !is_shader(p)).collect();
    let idx = semantic_index(root, &parsed);
    let mut out = Vec::new();
    super::for_iterable::run(&parsed, &idx, &mut out);
    out
}

/// How the `WJ0002` of a call into a module that the file has not imported starts (`resolver_errors` keeps it by this).
pub(super) const UNKNOWN_MODULE: &str = "cannot find module";

/// The name-resolution diagnostics of `parsed`, and the resolution itself (the semantic index reads it).
pub(super) fn resolve_phase<'a>(root: &Path, parsed: &[&'a Parsed], by_file: &HashMap<String, &Parsed>, out: &mut Vec<Diagnostic>) -> resolve::ResolvedProgram<'a> {
    let (r, base, paths) = resolve_files(root, parsed);
    missing_module_imports(root, parsed, by_file, &r, &base, out);
    let span_for = |loc: &Option<crate::source_map::Location>, word: &str| {
        let l = loc.as_ref()?;
        let p = by_file.get(l.file.to_string_lossy().as_ref())?;
        let ix = SourceIndex::new(p.file.clone(), &p.text);
        let sl = Some(l.clone());
        Locator::new(&ix).word(&sl, word)
    };
    let mut deps = manifest_deps(root);
    // a crate named by a `use` (`use axum::Router`) is declared by that import, whether or not wj.toml lists it
    for p in parsed {
        for line in p.text.lines() {
            let t = line.trim_start();
            let t = t.strip_prefix("pub ").unwrap_or(t);
            if let Some(rest) = t.strip_prefix("use ") {
                let head: String = rest.trim_start_matches("::").chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !head.is_empty() {
                    deps.insert(head);
                }
            }
        }
    }
    for c in &r.calls {
        match &c.res {
            // `github::list_issues()` where nothing named `github` is declared, imported, a dependency or part of std
            Res::Unresolved(Reason::External(_)) if c.kind == resolve::CallKind::Path => {
                let head = c.callee.split("::").next().unwrap_or("");
                let lowercase = head.chars().next().is_some_and(|ch| ch.is_lowercase());
                let known = super::semantic::is_std_name(head)
                    || STD_LIKE_HEADS.contains(&head)
                    || matches!(head, "self" | "super" | "crate")
                    || deps.contains(head)
                    || r.body_uses.iter().any(|(module, u)| {
                        *module == c.module
                            && u.binding == resolve::Binding::Named(head.to_string())
                    })
                    || !r
                        .collected
                        .lookup(c.module, head, resolve::Ns::Type)
                        .is_empty();
                if lowercase && !known {
                    let mut d = Diagnostic::error(
                        "WJ0002",
                        format!(
                            "{UNKNOWN_MODULE} `{head}` in this scope (in `{}`)",
                            c.callee
                        ),
                    );
                    if let Some(sp) = span_for(&c.location, head) {
                        d = d.at(sp.with_label("no module with this name"));
                    }
                    out.push(d.with_help(format!("declare `mod {head}`, import it with `use`, or add `{head}` to [dependencies] in wj.toml")));
                }
            }
            // `use std::test::*` then a removed assertion spelling: the canonical name is known exactly
            Res::Unresolved(Reason::External(path))
                if c.kind == resolve::CallKind::Free
                    && path.starts_with("std::test")
                    && crate::stdlib_surface::removed_names::replacement(&c.callee).is_some() =>
            {
                let new = crate::stdlib_surface::removed_names::replacement(&c.callee).unwrap_or_default();
                let mut d = Diagnostic::error("WJ0002", format!("cannot find function `{}` in `std::test`", c.callee));
                if let Some(sp) = span_for(&c.location, &c.callee) {
                    d = d.at(sp.clone().with_label("removed from std::test")).with_fix(Fix {
                        description: format!("rename to `{new}`"),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![Edit { span: crate::diagnostics::Span { label: None, ..sp }, replacement: new.to_string() }],
                    });
                }
                out.push(d.with_help(format!("`{}` was removed from `std::test`: use `{new}`", c.callee)));
            }
            // Language intrinsics (`debug`, `todo`, ...) are provided by the compiler, not the program.
            Res::Unresolved(Reason::NotFound(_))
                if c.kind == resolve::CallKind::Free
                    && crate::intrinsics::Intrinsic::from_call_name(&c.callee).is_none() =>
            {
                let mut d = Diagnostic::error("WJ0002", format!("cannot find function `{}` in this scope", c.callee));
                if let Some(sp) = span_for(&c.location, &c.callee) {
                    d = d.at(sp.with_label("not found in this scope"));
                }
                let names: Vec<String> = r
                    .defs()
                    .iter()
                    .filter(|d| matches!(d.kind, DefKind::Fn))
                    .map(|d| d.name.clone())
                    .collect();
                let best = names
                    .iter()
                    .filter(|n| **n != c.callee)
                    .map(|n| (crate::fuzzy_matcher::levenshtein_distance(&c.callee, n), n))
                    .filter(|(dist, _)| *dist <= (c.callee.len() / 3).clamp(1, 3))
                    .min_by_key(|(dist, n)| (*dist, (*n).clone()));
                // a removed `std::test` spelling: the canonical name is known exactly (shared with `wj fix`)
                let removed = crate::stdlib_surface::removed_names::replacement(&c.callee);
                d = match (removed, best) {
                    (Some(new), _) => {
                        let mut d = d.with_help(format!("`{}` was removed from `std::test`: use `{new}`", c.callee));
                        if let Some(sp) = span_for(&c.location, &c.callee) {
                            d = d.with_fix(Fix {
                                description: format!("rename to `{new}`"),
                                applicability: Applicability::MachineApplicable,
                                edits: vec![Edit { span: crate::diagnostics::Span { label: None, ..sp }, replacement: new.to_string() }],
                            });
                        }
                        d
                    }
                    (None, Some((_, n))) => d.with_help(format!("a function with a similar name exists: `{n}`")),
                    (None, None) => d.with_help("define it, or import it with `use`"),
                };
                out.push(d);
            }
            Res::Def(id) if matches!(c.kind, resolve::CallKind::Free | resolve::CallKind::Path) => {
                let def = r.defs().get(*id);
                let checked = matches!(def.kind, DefKind::Fn | DefKind::AssocFn { .. });
                if checked && c.arg_count != def.arity {
                    let mut d = Diagnostic::error(
                        "WJ0013",
                        format!(
                            "function `{}` takes {} argument{} but {} {} supplied",
                            c.callee,
                            def.arity,
                            if def.arity == 1 { "" } else { "s" },
                            c.arg_count,
                            if c.arg_count == 1 { "was" } else { "were" }
                        ),
                    );
                    let last = c.callee.rsplit("::").next().unwrap_or(&c.callee);
                    let sp = span_for(&c.location, last).or_else(|| {
                        let p = by_file.values().find(|p| p.text.contains(last))?;
                        let ix = SourceIndex::new(p.file.clone(), &p.text);
                        Locator::new(&ix).first_use(last)
                    });
                    if let Some(sp) = sp {
                        d = d.at(sp.with_label(format!("expected {} argument(s)", def.arity)));
                    }
                    if let Some(l) = &def.location {
                        d = d.with_note(format!("defined at {}:{}", l.file.display(), l.line));
                    }
                    out.push(d);
                }
            }
            _ => {}
        }
    }
    // WJ0019: the privacy check the interpreter shares (`resolve::private_uses`): a private item called, imported or
    // re-exported outside its module and that module's descendants.
    for pu in resolve::private_uses(&r) {
        let def = r.defs().get(pu.def);
        let last = pu.written.rsplit("::").next().unwrap_or(&pu.written).to_string();
        let mut d = Diagnostic::error("WJ0019", pu.message(&r));
        let sp = span_for(pu.location, &last).or_else(|| {
            let p = by_file.values().find(|p| p.text.contains(&last))?;
            let ix = SourceIndex::new(p.file.clone(), &p.text);
            Locator::new(&ix).first_use(&last)
        });
        if let Some(sp) = sp {
            let label = match pu.kind {
                resolve::PrivateUseKind::ReExport => format!("re-exports a private {}", resolve::noun(def.kind)),
                _ => format!("private {}", resolve::noun(def.kind)),
            };
            d = d.at(sp.with_label(label));
        }
        out.push(d.with_help(pu.help(&r)));
    }
    implicit_reexport_diagnostics(&r, &paths, parsed, by_file, out);
    // WJ0214 (E0034): `x.m()` that two traits in scope both answer
    for a in &r.ambiguous_methods {
        let names: Vec<String> = a.traits.iter().map(|t| format!("`{t}`")).collect();
        let mut d = Diagnostic::error("WJ0214", format!("multiple applicable items in scope (E0034): `{}::{}` is provided by the traits {}", a.ty, a.method, names.join(" and ")));
        let found = parsed.iter().find_map(|p| p.parser.span_snapshot().expr_at(a.key.0).map(|ns| (p, ns)));
        if let Some((p, ns)) = found {
            let ix = SourceIndex::new(p.file.clone(), &p.text);
            d = d.at(ix.span(ns.byte_start, ns.byte_end).with_label("more than one trait provides this method"));
        }
        out.push(d.with_help(format!("call the trait you mean: `Trait::{}(x)`", a.method)));
    }
    extension_call_diagnostics(root, parsed, &paths, out);
    for u in resolve::unclear_imports(&r, &manifest_deps(root)) {
        let mut d = Diagnostic::error(resolve::UNCLEAR_IMPORT, u.message());
        if let Some(sp) = span_for(u.location, &u.head) {
            d = d.at(sp.with_label("two modules have this name"));
        }
        out.push(d.with_help(u.help()));
    }
    for rd in &r.report.diagnostics {
        if rd.kind == DiagnosticKind::BadImport {
            let word = rd.message.rsplit("::").next().unwrap_or("").trim_matches('`').to_string();
            let mut d = Diagnostic::error("WJ0006", rd.message.clone());
            if let Some(sp) = span_for(&rd.location, &word) {
                d = d.at(sp.with_label("no such module or item"));
            }
            out.push(d.with_help("check the path, or create / declare the module"));
        }
    }
    // WJ0006: an import of an item a Windjammer source dependency does not declare (`dep_imports.rs`)
    // (the dependency sources are read only when an import names a declared dependency)
    let declared = manifest_deps(root);
    let names_dependency = r.collected.modules.values().flat_map(|s| &s.uses).any(|u| u.segments.len() > 1 && declared.contains(&u.segments[0]));
    if let Some(dir) = super::effects::manifest_path(root).and_then(|m| m.parent().map(Path::to_path_buf)).filter(|_| names_dependency) {
        let deps = super::dep_sources::load(&dir);
        for m in super::dep_imports::missing_items(&r, &deps) {
            let mut d = Diagnostic::error("WJ0006", m.message());
            if let Some(sp) = span_for(&m.decl.location, &m.missing) {
                d = d.at(sp.with_label(format!("not declared in `{}`", m.within)));
            }
            out.push(d.with_help(m.help()));
        }
    }
    r
}

/// The semantic index of `parsed`, with every trait an impl names resolved through the impl's module scope.
pub(super) fn semantic_index(root: &Path, parsed: &[&Parsed]) -> Index {
    let (r, _, _) = resolve_files(root, parsed);
    let programs: Vec<_> = parsed.iter().map(|p| &p.program).collect();
    Index::build(&programs, &r.collected)
}

/// Input: this file and the stdlib only (see `file_cache.rs`); keep it that way or key the memo on the new input.
fn analysis_phase(p: &Parsed, tables: std::sync::Arc<StdlibTables>, session: &crate::program_analysis::ProgramAnalysis) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // the analyzer's and numeric inference's answers for this file, shared with the move prediction and local mutability
    let key = crate::program_analysis::FileKey::new(&p.file, &p.text);
    let analysis = session.first_pass(&key, &p.program);
    crate::debug_env::phase("check-analyzer");
    match &analysis.result {
        Ok(crate::program_analysis::Analyzed { functions: analyzed, registry, .. }) => {
            let num = session.numeric(&key, &p.program);
            crate::debug_env::phase("check-numeric-new");
            for e in &num.errors {
                out.push(
                    Diagnostic::error("WJ0027", e.clone())
                        .with_note(format!("in {}", p.file)),
                );
            }
            crate::debug_env::phase("check-numeric");
            let mut pipeline = crate::ir::IrPipeline::new().with_stdlib_tables(tables);
            let module = pipeline.lower_to_ir(analyzed, registry, None);
            crate::debug_env::phase("check-ir");
            use crate::ir::pipeline::DiagnosticSeverity as S;
            for d in &module.diagnostics {
                // Only the solvers' real violations; shadow-mode constraint chatter is not a finding.
                let real = ["Effect violation", "Execution"].iter().any(|p| d.message.starts_with(p));
                if d.severity != S::Error || !real {
                    continue;
                }
                out.push(
                    convert::ir(d.severity == S::Error, d.severity == S::Warning, &d.message)
                        .with_note(format!("in {}", p.file)),
                );
            }
        }
        Err(e) => out.push(
            Diagnostic::error("WJ0028", e.to_string()).with_note(format!("in {}", p.file)),
        ),
    }
    // uses after a move rustc would reject, read from the generated Rust (ADR-0030); only for a file
    // that is otherwise clean, so a broken file does not report moves on top of its errors. (Integer widths are
    // predicted by the driver from the Rust `wj build` emits: `cli::widths_gate`, ADR-0033.)
    if nothing_to_predict(p) {
        super::moves::skip(&p.file, &p.text);
    } else if !out.iter().any(|d| d.is_error()) {
        out.extend(super::moves::predict(&p.program, &p.text, &p.file, session));
    }
    crate::debug_env::phase("check-moves");
    out
}

/// Where `line` goes in a module file: after its last top-level `mod` / `pub mod` / `use` / `pub use` line (a multi-line
/// `use { .. }` counts to its closing brace), else after the leading comments. Returns the byte offset.
fn reexport_insertion_offset(text: &str) -> usize {
    let mut at = 0;
    let mut after_comments = 0;
    let mut in_braces = false;
    let mut leading = true;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        let t = line.trim_end();
        if in_braces {
            if t.contains('}') {
                in_braces = false;
                at = end;
            }
        } else if ["mod ", "pub mod ", "use ", "pub use "].iter().any(|k| t.starts_with(k)) {
            if t.contains('{') && !t.contains('}') {
                in_braces = true;
            } else {
                at = end;
            }
            leading = false;
        } else if leading && (t.is_empty() || t.starts_with("//")) {
            after_comments = end;
        } else {
            leading = false;
        }
        pos = end;
    }
    if at == 0 { after_comments } else { at }
}

/// WJ0194 (ADR-0040): a use that depends on a module re-exporting its child's item without a `pub use`. One
/// diagnostic per (re-exporting module, item), at the first use; its fix inserts the `pub use` line in the module file.
fn implicit_reexport_diagnostics(r: &resolve::ResolvedProgram<'_>, paths: &[Vec<String>], parsed: &[&Parsed], by_file: &HashMap<String, &Parsed>, out: &mut Vec<Diagnostic>) {
    let module_files: HashMap<String, &Parsed> = paths.iter().zip(parsed).map(|(m, p)| (m.join("::"), *p)).collect();
    // A lone source is its own crate: module paths in the message start at its tree, never at where it was found.
    let crate_root: Vec<String> = match paths {
        [only] => only.clone(),
        _ => Vec::new(),
    };
    let mut seen: Vec<(resolve::DefId, resolve::DefId)> = Vec::new();
    for ir in resolve::implicit_reexports(r) {
        if seen.contains(&(ir.reexporter, ir.def)) {
            continue;
        }
        seen.push((ir.reexporter, ir.def));
        let mut d = Diagnostic::error("WJ0194", ir.message_in(r, &crate_root));
        let last = ir.written.rsplit("::").next().unwrap_or(&ir.written).to_string();
        if let Some(l) = &ir.location {
            if let Some(p) = by_file.get(l.file.to_string_lossy().as_ref()) {
                let ix = SourceIndex::new(p.file.clone(), &p.text);
                let sl = Some(l.clone());
                if let Some(sp) = Locator::new(&ix).word(&sl, &last) {
                    d = d.at(sp.with_label("relies on an implicit re-export"));
                }
            }
        }
        let line = ir.line(r);
        let def_path = resolve::relative_path(&r.defs().get(ir.def).path, &crate_root);
        d = d.with_help(format!("add `{line}` to {}, or name the item `{def_path}`", match module_files.get(&r.defs().get(ir.reexporter).path) {
            Some(p) => p.file.clone(),
            None => "the module".to_string(),
        }));
        if let Some(p) = module_files.get(&r.defs().get(ir.reexporter).path) {
            let at = reexport_insertion_offset(&p.text);
            let ix = SourceIndex::new(p.file.clone(), &p.text);
            let mut text = format!("{line}\n");
            // a file whose last line has no newline: the insertion point is the end of text
            if at > 0 && !p.text[..at].ends_with('\n') {
                text.insert(0, '\n');
            }
            let edit = crate::diagnostics::Edit { span: ix.span(at, at), replacement: text };
            d = d.with_fix(crate::diagnostics::Fix {
                description: format!("add `{line}`"),
                applicability: crate::diagnostics::Applicability::MachineApplicable,
                edits: vec![edit],
            });
        }
        out.push(d);
    }
}
