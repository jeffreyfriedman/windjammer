//! A package's own Rust half, served by the crate host (docs/design/interp-package-rust-half.md, ADR-0031).
//!
//! A hybrid package (a `wj.toml` next to a `Cargo.toml` whose `lib.rs` mounts the generated code) reaches
//! hand-written Rust in two ways: `extern fn`s whose bodies live in `ffi/` (or `src/ffi/`), and `crate::<module>`
//! paths into a Rust module the Cargo `lib.rs` declares. For each such package of the program (the root package and
//! its Windjammer path dependencies) this writes a small library crate, `wj_pkg_<crate>`, that mounts only those
//! hand-written files with `#[path]`, declares the externs as the compiled build does and wraps them in owned Rust
//! functions. The host depends on it and calls the wrappers and module functions like any crate function.

use crate::interpreter::crate_host::sig::{crate_fn_sig_in, CrateFnSig, Opaque, Pass};
use crate::parser::{FunctionDecl, Item, Type};
use crate::package::own_rust::{crate_modules_used, rust_modules, wj_files, wj_use_module};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One generated package crate.
pub struct PkgCrate {
    /// Cargo name and directory name under the host's `pkgs/` (`wj_pkg_<crate>`).
    pub dir_name: String,
    pub cargo_toml: String,
    pub lib_rs: String,
    /// Every Rust file the crate mounts (their contents are part of the host key).
    pub inputs: Vec<PathBuf>,
}

/// The Rust halves of a program's packages.
#[derive(Default)]
pub struct PkgHalves {
    pub sigs: Vec<CrateFnSig>,
    pub crates: Vec<PkgCrate>,
    /// Functions that cannot cross to the host, with the reason.
    pub skipped: Vec<String>,
    /// Problems in the package sources that the run reports as warnings (a generated file where Rust belongs).
    pub notes: Vec<String>,
}

impl PkgHalves {
    /// Host key input: the generated crates and the contents of every file they mount.
    pub fn key_text(&self) -> String {
        let mut s = String::new();
        for c in &self.crates {
            s.push_str(&c.dir_name);
            s.push_str(&c.cargo_toml);
            s.push_str(&c.lib_rs);
            for f in &c.inputs {
                s.push_str(&f.display().to_string());
                s.push_str(&std::fs::read_to_string(f).unwrap_or_default());
            }
        }
        s
    }

    /// Write the crates under `host_dir/pkgs/`; returns their `[dependencies]` lines for the host.
    pub fn write(&self, host_dir: &Path) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        for c in &self.crates {
            let dir = host_dir.join("pkgs").join(&c.dir_name);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            std::fs::write(dir.join("Cargo.toml"), &c.cargo_toml).map_err(|e| e.to_string())?;
            std::fs::write(dir.join("lib.rs"), &c.lib_rs).map_err(|e| e.to_string())?;
            lines.push(format!("{} = {{ path = \"pkgs/{}\" }}", c.dir_name, c.dir_name));
        }
        Ok(lines)
    }
}

/// The packages whose Rust half the program can reach: the root package (named by its library name) and every
/// Windjammer path dependency, `(crate name, package directory)`.
fn packages(project_root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if let Some(name) = crate::module_system::project::own_lib_name(project_root) {
        out.push((name, project_root.to_path_buf()));
    }
    if let Ok(nodes) = crate::package::graph::resolve(project_root) {
        for n in nodes.into_iter().filter(|n| n.kind == crate::package::graph::DepKind::Windjammer) {
            if let Some(root) = n.root.clone() {
                if !out.iter().any(|(_, d)| d == &root) {
                    out.push((n.crate_name(), root));
                }
            }
        }
    }
    out
}

/// Is `file` a `mod.rs` the compiled build wrote? The check in front of every mount of a package's Rust: such a file is not
/// hand-written, and it can declare modules that exist only as `.wj` sources.
fn is_build_output(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| crate::module_system::is_generated_mod_rs(&t))
}

/// The warning for a build output that is not mounted. `lost` says what the run cannot call without it.
fn build_output_note(file: &Path, lost: &str, keep: &str) -> String {
    format!("`{}` is output of the compiled build (its header says so), not hand-written Rust, so {lost}; delete it from the sources or keep the hand-written bodies in {keep}", file.display())
}

/// Every `.rs` file under `dir` (what a mounted module directory may pull in).
fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// The `extern fn` declarations of the parsed programs, first declaration of each name.
fn externs(programs: &[&'static crate::parser::Program<'static>]) -> Vec<&'static FunctionDecl<'static>> {
    fn walk(items: &'static [Item<'static>], out: &mut Vec<&'static FunctionDecl<'static>>) {
        for it in items {
            match it {
                Item::Function { decl, .. } if decl.is_extern => {
                    if !out.iter().any(|d| d.name == decl.name) {
                        out.push(decl);
                    }
                }
                Item::Mod { items, .. } => walk(items, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for p in programs {
        walk(&p.items, &mut out);
    }
    out
}

fn parse_wj(file: &Path) -> Option<&'static crate::parser::Program<'static>> {
    let src = std::fs::read_to_string(file).ok()?;
    let tokens = crate::lexer::Lexer::new(&src).tokenize_with_locations();
    let mut parser = crate::parser::Parser::new_with_source(tokens, file.display().to_string(), src.clone());
    let program = parser.parse().ok()?;
    Some(Box::leak(Box::new(program)))
}

fn is_string(t: &Type) -> bool {
    matches!(t, Type::String) || matches!(t, Type::Custom(n) if n == "string" || n == "String")
}

/// A TOML value written inline (`{ path = "..", features = [..] }`).
fn inline(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => format!("{s:?}"),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::Array(a) => format!("[{}]", a.iter().map(inline).collect::<Vec<_>>().join(", ")),
        toml::Value::Table(t) => format!("{{ {} }}", t.iter().map(|(k, v)| format!("{k} = {}", inline(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// The package's Cargo `[dependencies]` for the generated crate: paths absolute, Windjammer packages left out (their
/// Rust is generated), `windjammer-runtime` replaced by this compiler's runtime.
fn dependency_lines(pkg_dir: &Path, cargo: &toml::Value, sources: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(deps) = cargo.get("dependencies").and_then(|d| d.as_table()) {
        for (name, spec) in deps {
            if name == "windjammer-runtime" {
                continue;
            }
            let mut spec = spec.clone();
            if let Some(t) = spec.as_table_mut() {
                if let Some(p) = t.get("path").and_then(|p| p.as_str()).map(|p| pkg_dir.join(p)) {
                    if p.join("wj.toml").is_file() {
                        continue;
                    }
                    let abs = std::fs::canonicalize(&p).unwrap_or(p);
                    t.insert("path".into(), toml::Value::String(abs.display().to_string()));
                }
            }
            lines.push(format!("{name} = {}", inline(&spec)));
        }
    }
    if sources.iter().any(|s| s.contains("windjammer_runtime")) {
        let rt = crate::cargo_toml::dependency_management::find_windjammer_runtime_path_with(None);
        let map = crate::cargo_toml::runtime_features::FeatureMap::load(&rt);
        let feats = crate::cargo_toml::runtime_features::runtime_features(map.as_ref(), sources.iter().map(|s| s.as_str()));
        let feats = feats.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join(", ");
        lines.push(format!("windjammer-runtime = {{ path = {:?}, default-features = false, features = [{feats}] }}", rt.display().to_string()));
    }
    lines
}

/// The shim module for `externs`: the declarations as the compiled build writes them (`string` is `FfiString`)
/// and an owned wrapper per extern that converts as the compiled call site does.
fn extern_shims(decls: &[&FunctionDecl<'_>], sigs: &[CrateFnSig]) -> String {
    use crate::interpreter::crate_host::gen::rust_type;
    let ffi = "::windjammer_runtime::ffi";
    let mut raw = String::new();
    let mut wrap = String::new();
    for (d, sig) in decls.iter().zip(sigs) {
        let mut rp = Vec::new();
        let mut wp = Vec::new();
        let mut args = Vec::new();
        for (p, (_, _, w)) in d.parameters.iter().zip(&sig.params) {
            if is_string(&p.type_) {
                rp.push(format!("{}: {ffi}::FfiString", p.name));
                args.push(format!("{ffi}::string_to_ffi({})", p.name));
            } else {
                rp.push(format!("{}: {}", p.name, rust_type(w)));
                args.push(p.name.clone());
            }
            wp.push(format!("{}: {}", p.name, rust_type(w)));
        }
        let str_ret = d.return_type.as_ref().is_some_and(is_string);
        let ret = rust_type(&sig.ret);
        let raw_ret = if str_ret { format!("{ffi}::FfiString") } else { ret.clone() };
        raw.push_str(&format!("        pub fn {}({}) -> {raw_ret};\n", d.name, rp.join(", ")));
        let call = format!("raw::{}({})", d.name, args.join(", "));
        let body = if str_ret { format!("{ffi}::ffi_to_string(unsafe {{ {call} }})") } else { format!("unsafe {{ {call} }}") };
        wrap.push_str(&format!("    pub fn {}({}) -> {ret} {{\n        {body}\n    }}\n", d.name, wp.join(", ")));
    }
    format!("pub mod __wj_extern {{\n    mod raw {{\n        #[allow(improper_ctypes, clashing_extern_declarations)]\n        extern \"C\" {{\n{raw}        }}\n    }}\n{wrap}}}\n")
}

/// Every Rust file a mounted module file brings (a `mod.rs` brings its directory).
fn mount_inputs(file: &Path, inputs: &mut Vec<PathBuf>) {
    match file.parent() {
        Some(parent) if file.file_name().is_some_and(|n| n == "mod.rs") => rs_files(parent, inputs),
        _ => inputs.push(file.to_path_buf()),
    }
}

/// The Rust modules the `.wj` files reach as `crate::<module>`, from their parsed items (not from text, so a mention in
/// a comment or a string does not count): `use` items, `use` statements in bodies, and `crate::m::f(..)` paths.
fn wj_wanted_modules(files: &[PathBuf]) -> BTreeSet<String> {
    use crate::check::semantic::visit::{walk_block, Visitor};
    use crate::parser::{Expression, Statement};
    struct Paths(BTreeSet<String>);
    impl Visitor for Paths {
        fn stmt(&mut self, s: &Statement<'_>) {
            if let Statement::Use { path, .. } = s {
                self.0.extend(wj_use_module(path));
            }
        }
        fn expr(&mut self, e: &Expression<'_>) {
            if let Expression::Identifier { name, .. } = e {
                let segments: Vec<String> = name.split("::").map(str::to_string).collect();
                if segments.len() >= 3 {
                    self.0.extend(wj_use_module(&segments));
                }
            }
        }
    }
    fn walk(items: &[Item<'_>], out: &mut Paths) {
        for it in items {
            match it {
                Item::Use { path, .. } => out.0.extend(wj_use_module(path)),
                Item::Mod { items, .. } => walk(items, out),
                Item::Function { decl, .. } => walk_block(out, &decl.body),
                Item::Impl { block, .. } => block
                    .functions
                    .iter()
                    .for_each(|f| walk_block(out, &f.body)),
                _ => {}
            }
        }
    }
    let mut out = Paths(BTreeSet::new());
    for p in files.iter().filter_map(|f| parse_wj(f)) {
        walk(&p.items, &mut out);
    }
    out.0
}

fn package_half(krate: &str, dir: &Path, out: &mut PkgHalves) {
    let Ok(cargo_text) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return };
    let Ok(cargo) = cargo_text.parse::<toml::Value>() else { return };
    let lib_rel = cargo.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs").to_string();
    let lib = dir.join(&lib_rel);
    let files = wj_files(dir);
    let texts: Vec<String> = files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    let wanted = wj_wanted_modules(&files);
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let dir_name = format!("wj_pkg_{krate}");
    let mut lib_rs = String::from("// generated by wj (crate host: a package's own Rust half). Do not edit.\n#![allow(dead_code, unused_imports, unused_variables, non_snake_case, clippy::all)]\n");
    let mut inputs = Vec::new();
    let mut sigs = Vec::new();
    let all_modules = rust_modules(&lib);
    let is_wj_module = |module: &str| {
        src_root.join(format!("{module}.wj")).is_file()
            || src_root.join(module).join("mod.wj").is_file()
    };
    // Rust modules the `.wj` sources import as `crate::X` (a Windjammer module of that name wins)
    let mut seeds: Vec<(String, PathBuf)> = Vec::new();
    for (module, file) in all_modules.iter().cloned() {
        if module == "ffi" || is_wj_module(&module) || !wanted.contains(&module) {
            continue;
        }
        let Some(parent) = file.parent() else { continue };
        if is_build_output(&file) {
            let lost = format!("the interpreter cannot call the functions of `crate::{module}` in `{krate}`");
            out.notes.push(build_output_note(&file, &lost, &format!("a Rust module `{module}` without a generated header")));
            continue;
        }
        let source = crate::package::rust_surface_gen::CrateSource {
            name: krate.to_string(),
            package: krate.to_string(),
            version: "0.0.0".into(),
            dir: parent.to_path_buf(),
            lib: file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            features: BTreeSet::new(),
        };
        let generated = match crate::package::rust_surface_gen::generate(&source) {
            Ok(g) => g,
            Err(e) => {
                out.skipped.push(format!("`crate::{module}` of `{krate}`: {e}"));
                continue;
            }
        };
        let text = crate::package::rust_surface_gen::render(&generated, crate::package::rust_surface_gen::Mode::Cache, None);
        let surface = crate::package::rust_surface::parse_surface(krate, file.clone(), text);
        let bytes = crate::interpreter::crate_host::sig::byte_monomorphs(&surface.text);
        let scope = Opaque { krate, types: &[], self_ty: None };
        for f in &surface.fns {
            match crate_fn_sig_in(&scope, f) {
                Ok(mut sig) => {
                    if let Some((_, names)) = bytes.iter().find(|(n, _)| *n == sig.name) {
                        sig.bytes_or_str = sig.params.iter().enumerate().filter(|(_, (p, _, _))| names.contains(p)).map(|(i, _)| i).collect();
                    }
                    sig.call = Some(format!("::{dir_name}::{module}::{}", sig.name));
                    sig.name = format!("{module}::{}", sig.name);
                    sigs.push(sig);
                }
                Err(why) => out.skipped.push(why),
            }
        }
        lib_rs.push_str(&format!("#[path = {:?}]\npub mod {module};\n", file.display().to_string()));
        mount_inputs(&file, &mut inputs);
        seeds.push((module, file));
    }
    // Rust modules the mounted ones use as `crate::Y` (and so on): mounted without functions of their own, so the
    // module that imports them compiles. Decided from the parsed Rust items.
    let mut mounted: BTreeSet<String> = seeds.iter().map(|(m, _)| m.clone()).collect();
    let mut queue: Vec<PathBuf> = seeds.iter().map(|(_, f)| f.clone()).collect();
    while let Some(file) = queue.pop() {
        let mut files = Vec::new();
        mount_inputs(&file, &mut files);
        let used: BTreeSet<String> = files.iter().flat_map(|f| crate_modules_used(f)).collect();
        for (module, dep) in &all_modules {
            if module == "ffi"
                || is_wj_module(module)
                || is_build_output(dep)
                || !used.contains(module)
                || !mounted.insert(module.clone())
            {
                continue;
            }
            lib_rs.push_str(&format!(
                "#[path = {:?}]\npub mod {module};\n",
                dep.display().to_string()
            ));
            mount_inputs(dep, &mut inputs);
            queue.push(dep.clone());
        }
    }
    // `extern fn`s whose bodies the package's `ffi` directory provides (the compiled test build mounts the same one)
    let ffi_dir = [dir.join("ffi"), dir.join("src").join("ffi")].into_iter().find(|d| d.join("mod.rs").is_file());
    if let Some(ffi_dir) = ffi_dir {
        let programs: Vec<_> = files.iter().zip(&texts).filter(|(_, t)| t.contains("extern")).filter_map(|(f, _)| parse_wj(f)).collect();
        let mut decls = Vec::new();
        let mut extern_sigs = Vec::new();
        for d in externs(&programs) {
            match crate_fn_sig_in(&Opaque { krate, types: &[], self_ty: None }, d) {
                Ok(mut sig) => {
                    sig.params.iter_mut().for_each(|(_, p, _)| *p = Pass::Owned);
                    sig.effects = None;
                    sig.call = Some(format!("::{dir_name}::__wj_extern::{}", d.name));
                    sig.ffi = Some(d.name.clone());
                    sig.name = format!("extern::{}", d.name);
                    decls.push(d);
                    extern_sigs.push(sig);
                }
                Err(why) => out.skipped.push(format!("extern {why}")),
            }
        }
        let mod_rs = ffi_dir.join("mod.rs");
        if is_build_output(&mod_rs) && !decls.is_empty() {
            let lost = format!("`{krate}`'s {} `extern fn`(s) have no body the interpreter can call [ffi.extern_fn]", decls.len());
            out.notes.push(build_output_note(&mod_rs, &lost, "`ffi/*.rs` without a generated mod.rs"));
        } else if !decls.is_empty() {
            lib_rs.push_str(&format!("#[path = {:?}]\npub mod ffi;\n", mod_rs.display().to_string()));
            lib_rs.push_str(&extern_shims(&decls, &extern_sigs));
            rs_files(&ffi_dir, &mut inputs);
            sigs.extend(extern_sigs);
        }
    }
    if sigs.is_empty() {
        return;
    }
    let mut sources: Vec<String> = inputs.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    sources.push(lib_rs.clone());
    let mut cargo_toml = format!("[package]\nname = \"{dir_name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\n");
    for line in dependency_lines(dir, &cargo, &sources) {
        cargo_toml.push_str(&line);
        cargo_toml.push('\n');
    }
    out.sigs.extend(sigs);
    out.crates.push(PkgCrate { dir_name, cargo_toml, lib_rs, inputs });
}

/// The Rust halves of the packages of the program rooted at `project_root`.
pub fn collect(project_root: &Path) -> PkgHalves {
    let mut out = PkgHalves::default();
    for (krate, dir) in packages(project_root) {
        package_half(&krate, &dir, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::own_rust::names_module;

    #[test]
    fn a_module_is_named_by_a_whole_path_segment() {
        let t = vec!["use crate::trace_ffi::frame_count\n".to_string()];
        assert!(names_module(&t, "trace_ffi"));
        assert!(!names_module(&t, "trace"));
        assert!(!names_module(&["use mycrate::trace_ffi::x".to_string()], "trace_ffi"));
    }

    #[test]
    fn inline_toml_keeps_tables_and_arrays() {
        let v: toml::Value = "x = { path = \"/a\", features = [\"web\"], default-features = false }".parse().unwrap();
        let s = inline(v.get("x").unwrap());
        assert!(s.contains("path = \"/a\"") && s.contains("features = [\"web\"]") && s.contains("default-features = false"), "{s}");
    }

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// A `mod.rs` as the compiled build writes it for a directory whose only module is `module` (the real writer).
    fn built_mod_rs(module: &str) -> String {
        let out = tempfile::tempdir().unwrap();
        write(&out.path().join(format!("{module}.rs")), "pub fn made() {}\n");
        crate::build_utils::generate_mod_file(out.path()).unwrap();
        std::fs::read_to_string(out.path().join("mod.rs")).unwrap()
    }

    /// A hybrid package named `pkg` whose Cargo `lib.rs` is `lib`.
    fn package(lib: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("wj.toml"), "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\n");
        write(&tmp.path().join("Cargo.toml"), "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        write(&tmp.path().join("src/lib.rs"), lib);
        tmp
    }

    const VERSIONING_WJ: &str = "extern fn pkg_api_version() -> i64\n\npub fn version() -> i64 {\n    pkg_api_version()\n}\n";
    const VERSIONING_RS: &str = "#[no_mangle]\npub extern \"C\" fn pkg_api_version() -> i64 {\n    7\n}\n";

    /// The package of t-64cd04: `ffi/mod.rs` is checked-in build output for a module that exists only as `.wj`.
    fn package_with_built_ffi() -> tempfile::TempDir {
        let tmp = package("mod ffi;\n");
        write(&tmp.path().join("src/ffi/versioning.wj"), VERSIONING_WJ);
        write(&tmp.path().join("src/ffi/mod.rs"), &built_mod_rs("versioning"));
        tmp
    }

    /// The warnings a run prints while it prepares the host. Only for a package that needs no host, so cargo never runs.
    fn warnings_without_a_host(root: &Path) -> Vec<String> {
        assert!(collect(root).crates.is_empty(), "the package needs a host build");
        let mut lines = Vec::new();
        let host = crate::cli::crate_host_build::ensure(root, &[], &mut |l| lines.push(l.to_string())).unwrap();
        assert!(host.is_none());
        lines
    }

    #[test]
    fn a_generated_ffi_mod_rs_is_not_mounted_and_is_warned_about_once() {
        let tmp = package_with_built_ffi();
        let halves = collect(tmp.path());
        assert!(halves.crates.is_empty(), "{}", halves.crates[0].lib_rs);
        assert!(halves.sigs.is_empty());
        assert_eq!(halves.notes.len(), 1, "{:?}", halves.notes);
        let file = tmp.path().join("src").join("ffi").join("mod.rs");
        assert!(halves.notes[0].contains(&file.display().to_string()), "{}", halves.notes[0]);
        // the id the load warning and the failing call carry
        assert!(halves.notes[0].contains("1 `extern fn`(s)") && halves.notes[0].contains("[ffi.extern_fn]"), "{}", halves.notes[0]);

        assert_eq!(warnings_without_a_host(tmp.path()), [format!("warning: {}", halves.notes[0])]);
    }

    #[test]
    fn a_hand_written_ffi_mod_rs_is_mounted() {
        let tmp = package("mod ffi;\n");
        write(&tmp.path().join("src/versioning.wj"), VERSIONING_WJ);
        write(&tmp.path().join("src/ffi/mod.rs"), "// Module declarations\npub mod versioning;\n");
        write(&tmp.path().join("src/ffi/versioning.rs"), VERSIONING_RS);
        let halves = collect(tmp.path());
        assert!(halves.notes.is_empty(), "{:?}", halves.notes);
        assert_eq!(halves.crates.len(), 1);
        assert!(halves.crates[0].lib_rs.contains("pub mod ffi;"), "{}", halves.crates[0].lib_rs);
        assert_eq!(halves.crates[0].inputs.len(), 2, "{:?}", halves.crates[0].inputs);
        assert_eq!(halves.sigs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["extern::pkg_api_version"]);
    }

    /// `src/trace/mod.rs` declares a module of the package; the `.wj` sources call it as `crate::trace::..`.
    fn package_with_trace(mod_rs: &str) -> tempfile::TempDir {
        let tmp = package("mod trace;\n");
        write(&tmp.path().join("src/report.wj"), "use crate::trace::frame_count\n\npub fn frames() -> i64 {\n    frame_count()\n}\n");
        write(&tmp.path().join("src/trace/mod.rs"), mod_rs);
        tmp
    }

    #[test]
    fn a_generated_module_mod_rs_is_not_mounted_and_is_warned_about_once() {
        // `trace/` holds only `frames.wj` and the checked-in build output, no `mod.wj`
        let tmp = package_with_trace(&built_mod_rs("frames"));
        write(&tmp.path().join("src/trace/frames.wj"), "pub fn frame_count() -> i64 {\n    1\n}\n");
        let halves = collect(tmp.path());
        assert!(halves.crates.is_empty(), "{}", halves.crates[0].lib_rs);
        assert_eq!(halves.notes.len(), 1, "{:?}", halves.notes);
        let file = tmp.path().join("src").join("trace").join("mod.rs");
        assert!(halves.notes[0].contains(&file.display().to_string()) && halves.notes[0].contains("`crate::trace`"), "{}", halves.notes[0]);
        assert_eq!(warnings_without_a_host(tmp.path()), [format!("warning: {}", halves.notes[0])]);

        // hand-written Rust elsewhere in the package is still served, without the generated module
        write(&tmp.path().join("src/lib.rs"), "mod trace;\nmod clock;\n");
        write(&tmp.path().join("src/clock.rs"), "pub fn ticks() -> i64 {\n    2\n}\n");
        write(&tmp.path().join("src/timer.wj"), "use crate::clock::ticks\n\npub fn now() -> i64 {\n    ticks()\n}\n");
        let halves = collect(tmp.path());
        assert_eq!(halves.crates.len(), 1);
        let lib_rs = &halves.crates[0].lib_rs;
        assert!(lib_rs.contains("pub mod clock;") && !lib_rs.contains("pub mod trace;"), "{lib_rs}");
        assert_eq!(halves.notes.len(), 1, "{:?}", halves.notes);
    }

    #[test]
    fn a_hand_written_module_mod_rs_is_mounted() {
        let tmp = package_with_trace("// Module declarations\nmod counter;\npub fn frame_count() -> i64 {\n    counter::COUNT\n}\n");
        write(&tmp.path().join("src/trace/counter.rs"), "pub const COUNT: i64 = 3;\n");
        let halves = collect(tmp.path());
        assert!(halves.notes.is_empty(), "{:?}", halves.notes);
        assert_eq!(halves.crates.len(), 1);
        assert!(halves.crates[0].lib_rs.contains("pub mod trace;"), "{}", halves.crates[0].lib_rs);
        assert_eq!(halves.crates[0].inputs.len(), 2, "{:?}", halves.crates[0].inputs);
        assert_eq!(halves.sigs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["trace::frame_count"]);
    }

    const VF_WJ: &str = "use crate::vf::make\n\npub fn three() -> i64 {\n    make(3)\n}\n";

    /// The `lib.rs` of the one host crate `collect` writes for the package at `root`.
    fn host_lib_rs(root: &Path) -> String {
        let halves = collect(root);
        assert_eq!(halves.crates.len(), 1, "{:?}", halves.notes);
        halves.crates[0].lib_rs.clone()
    }

    #[test]
    fn a_rust_module_used_by_a_mounted_one_is_mounted_too() {
        let tmp = package("pub mod simple_vnode;\npub mod vf;\n");
        write(
            &tmp.path().join("src/simple_vnode.rs"),
            "pub struct V(pub u32);\n",
        );
        write(
            &tmp.path().join("src/vf.rs"),
            "use crate::simple_vnode::V;\npub fn make(n: u32) -> u32 {\n    V(n).0\n}\n",
        );
        write(&tmp.path().join("src/vf_test.wj"), VF_WJ);
        let lib_rs = host_lib_rs(tmp.path());
        assert!(
            lib_rs.contains("pub mod vf;") && lib_rs.contains("pub mod simple_vnode;"),
            "{lib_rs}"
        );
    }

    #[test]
    fn the_closure_follows_groups_globs_renames_and_chains() {
        let tmp = package("mod a;\nmod b;\nmod c;\nmod d;\nmod e;\nmod f;\n");
        write(
            &tmp.path().join("src/vf.wj"),
            "use crate::a::make\n\npub fn three() -> i64 {\n    make(3)\n}\n",
        );
        write(
            &tmp.path().join("src/a.rs"),
            "use crate::{b::X, c as cc};\npub fn make(n: i64) -> i64 {\n    n + X\n}\n",
        );
        write(
            &tmp.path().join("src/b.rs"),
            "pub use crate::d::*;\npub const X: i64 = 1;\n",
        );
        write(
            &tmp.path().join("src/c.rs"),
            "pub fn c() -> i64 {\n    crate::e::e()\n}\n",
        );
        write(&tmp.path().join("src/d.rs"), "pub fn d() {}\n");
        write(
            &tmp.path().join("src/e.rs"),
            "pub fn e() -> i64 {\n    1\n}\n",
        );
        write(&tmp.path().join("src/f.rs"), "pub fn f() {}\n");
        let lib_rs = host_lib_rs(tmp.path());
        for m in ["a", "b", "c", "d", "e"] {
            assert!(lib_rs.contains(&format!("pub mod {m};")), "{m}: {lib_rs}");
        }
        assert!(!lib_rs.contains("pub mod f;"), "{lib_rs}");
    }

    #[test]
    fn a_mention_in_a_comment_or_string_mounts_nothing() {
        let tmp = package("mod simple_vnode;\nmod clock;\nmod vf;\n");
        write(
            &tmp.path().join("src/simple_vnode.rs"),
            "pub struct V(pub u32);\n",
        );
        write(
            &tmp.path().join("src/clock.rs"),
            "pub fn ticks() -> i64 {\n    2\n}\n",
        );
        // `.wj`: `crate::simple_vnode` only in a comment, `crate::clock` only in a string
        write(&tmp.path().join("src/vf_test.wj"), &format!("// crate::simple_vnode is not imported\n{VF_WJ}\npub fn s() -> string {{\n    \"use crate::clock::ticks\"\n}}\n"));
        // `.rs`: the same two mentions, in a comment and a string
        write(&tmp.path().join("src/vf.rs"), "// use crate::simple_vnode::V;\npub fn make(n: u32) -> u32 {\n    let _ = \"crate::clock::ticks\";\n    n\n}\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(lib_rs.contains("pub mod vf;"), "{lib_rs}");
        assert!(
            !lib_rs.contains("simple_vnode") && !lib_rs.contains("clock"),
            "{lib_rs}"
        );
    }

    #[test]
    fn a_crate_path_in_a_body_is_a_parsed_use_of_the_module() {
        let tmp = package("mod clock;\nmod vf;\n");
        write(&tmp.path().join("src/clock.rs"), "pub fn ticks() -> i64 {\n    2\n}\n");
        write(&tmp.path().join("src/vf.rs"), "pub fn make(n: u32) -> u32 {\n    n\n}\n");
        write(&tmp.path().join("src/a_test.wj"), "pub fn three() -> i64 {\n    crate::clock::ticks()\n}\n");
        let lib_rs = host_lib_rs(tmp.path());
        assert!(lib_rs.contains("pub mod clock;") && !lib_rs.contains("pub mod vf;"), "{lib_rs}");
    }
}
