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
use std::collections::BTreeSet;
use crate::package::own_rust::{names_module, rust_modules, wj_files};
use std::path::{Path, PathBuf};

/// One generated package crate.
pub struct PkgCrate {
    /// Cargo name and directory name under the host's `pkgs/` (`wj_pkg_<crate>`).
    pub dir_name: String,
    pub cargo_toml: String,
    pub lib_rs: String,
    /// Every Rust file the crate mounts (their contents are part of the host key).
    pub inputs: Vec<PathBuf>,
    /// Sibling Windjammer packages whose `ffi` module this crate's Rust names (`db_wire::ffi::..`), as crate names.
    pub needs: Vec<String>,
}

/// The Rust halves of a program's packages.
#[derive(Default)]
pub struct PkgHalves {
    pub sigs: Vec<CrateFnSig>,
    pub crates: Vec<PkgCrate>,
    /// Functions that cannot cross to the host, with the reason.
    pub skipped: Vec<String>,
    /// Manifest errors (WJ0221): a package's `Cargo.toml` links a Windjammer package its `wj.toml` does not declare.
    pub problems: Vec<String>,
    /// Rust halves the host cannot serve yet, each with its reason (WJ0222, a warning); the calls into them stay unbridged.
    pub unserved: Vec<String>,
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
/// Windjammer path dependency, `(crate name, package directory, the dependencies its own wj.toml declares)`.
fn packages(project_root: &Path) -> Vec<(String, PathBuf, Vec<crate::package::graph::DepNode>)> {
    let mut out = Vec::new();
    // one walk of the dependency graph (`graph::package_graph`, the one `wj build` and the interpreter's loader use):
    // each package's own `wj.toml` declarations come from it, so the host links exactly the declared edges
    let graph = crate::package::graph::package_graph(project_root, false).ok();
    if let Some(name) = crate::module_system::project::own_lib_name(project_root) {
        out.push((name, project_root.to_path_buf(), graph.as_ref().map(|g| g.declares.clone()).unwrap_or_default()));
    }
    for step in graph.iter().flat_map(|g| g.steps.iter()) {
        if !out.iter().any(|(_, d, _)| d == &step.dir) {
            out.push((step.node.crate_name(), step.dir.clone(), step.declares.clone()));
        }
    }
    out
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

fn package_half(krate: &str, dir: &Path, declares: &[crate::package::graph::DepNode], out: &mut PkgHalves) {
    let Ok(cargo_text) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return };
    let Ok(cargo) = cargo_text.parse::<toml::Value>() else { return };
    let declared = declared_siblings(declares);
    for (name, path, root) in cargo_siblings(dir, &cargo) {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if !declared.iter().any(|(_, r)| canon(r) == canon(&root)) {
            out.problems.push(format!(
                "WJ0221: package `{krate}`: its Cargo.toml links the Windjammer package `{name}` ({path}) but its wj.toml does not declare it; add `{name} = {{ path = \"{path}\" }}` under [dependencies] in {}",
                dir.join("wj.toml").display()
            ));
        }
    }
    let lib_rel = cargo.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).unwrap_or("src/lib.rs").to_string();
    let lib = dir.join(&lib_rel);
    let files = wj_files(dir);
    let texts: Vec<String> = files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    let src_root = if dir.join("src").is_dir() { dir.join("src") } else { dir.to_path_buf() };
    let dir_name = format!("wj_pkg_{krate}");
    let mut lib_rs = String::from("// generated by wj (crate host: a package's own Rust half). Do not edit.\n#![allow(dead_code, unused_imports, unused_variables, non_snake_case, clippy::all)]\n");
    let mut inputs = Vec::new();
    let mut sigs = Vec::new();
    // Rust modules the `.wj` sources name as `crate::X` (a Windjammer module of that name wins)
    for (module, file) in rust_modules(&lib) {
        let wj_module = src_root.join(format!("{module}.wj")).is_file() || src_root.join(&module).join("mod.wj").is_file();
        if module == "ffi" || wj_module || !names_module(&texts, &module) {
            continue;
        }
        let Some(parent) = file.parent() else { continue };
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
        if file.file_name().is_some_and(|n| n == "mod.rs") {
            rs_files(parent, &mut inputs);
        } else {
            inputs.push(file.clone());
        }
    }
    // `extern fn`s whose bodies the package's `ffi` directory provides (the compiled test build mounts the same one)
    let ffi_dir = [dir.join("ffi"), dir.join("src").join("ffi")].into_iter().find(|d| d.join("mod.rs").is_file());
    if let Some(ffi_dir) = ffi_dir {
        let programs: Vec<_> = files.iter().zip(&texts).filter(|(_, t)| t.contains("extern")).filter_map(|(f, _)| parse_wj(f)).collect();
        let mut decls = Vec::new();
        let mut extern_sigs = Vec::new();
        let ffi_text = {
            let mut files = Vec::new();
            rs_files(&ffi_dir, &mut files);
            files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<Vec<_>>().join("\n")
        };
        for d in externs(&programs) {
            // an `extern fn` links by symbol: the package whose `ffi` code defines it serves it, however many
            // packages declare it (`db-embedded` declares what `db-wal`'s `ffi` defines)
            if !defines_extern(&ffi_text, &d.name) {
                continue;
            }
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
        if !decls.is_empty() {
            lib_rs.push_str(&format!("#[path = {:?}]\npub mod ffi;\n", ffi_dir.join("mod.rs").display().to_string()));
            lib_rs.push_str(&extern_shims(&decls, &extern_sigs));
            rs_files(&ffi_dir, &mut inputs);
            sigs.extend(extern_sigs);
        }
    }
    if sigs.is_empty() {
        return;
    }
    let mut needs = Vec::new();
    {
        let mut texts: Vec<String> = inputs.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
        texts.push(lib_rs.clone());
        for (sib, _) in &declared {
            let used = sibling_uses(&texts, sib);
            if used.is_empty() {
                continue;
            }
            if used.iter().all(|seg| seg == "ffi") {
                needs.push(sib.clone());
            } else {
                // the Rust half names items the sibling's Windjammer code generates; only a compiled build of that
                // sibling provides them, so the host cannot serve this package yet (its calls stay unbridged)
                let other: Vec<&str> = used.iter().filter(|s| *s != "ffi").map(|s| s.as_str()).collect();
                out.unserved.push(format!("WJ0222: package `{krate}`: its Rust half names items `{sib}`'s Windjammer code generates ({}); the crate host serves a sibling's `ffi` module only, so this package's externs stay unbridged", other.join(", ")));
                return;
            }
        }
    }
    let mut sources: Vec<String> = inputs.iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect();
    sources.push(lib_rs.clone());
    let mut cargo_toml = format!("[package]\nname = \"{dir_name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[lib]\npath = \"lib.rs\"\n\n[dependencies]\n");
    for line in dependency_lines(dir, &cargo, &sources) {
        cargo_toml.push_str(&line);
        cargo_toml.push('\n');
    }
    out.sigs.extend(sigs);
    out.crates.push(PkgCrate { dir_name, cargo_toml, lib_rs, inputs, needs });
}

/// The Rust halves of the packages of the program rooted at `project_root`.
pub fn collect(project_root: &Path) -> PkgHalves {
    let mut out = PkgHalves::default();
    for (krate, dir, declares) in packages(project_root) {
        package_half(&krate, &dir, &declares, &mut out);
    }
    link_siblings(&mut out);
    out
}

/// Give each crate the sibling crates its Rust half names (`db_wire::ffi::..` is the `wj_pkg_db_wire` crate under
/// that name). A crate whose sibling has no crate of its own cannot compile, and neither can what names it: both
/// are dropped with their functions, and the host builds without them.
fn link_siblings(out: &mut PkgHalves) {
    loop {
        let have: Vec<String> = out.crates.iter().map(|c| c.dir_name.clone()).collect();
        let Some(i) = out.crates.iter().position(|c| c.needs.iter().any(|n| !have.contains(&format!("wj_pkg_{n}")))) else { break };
        let gone = out.crates.remove(i);
        let krate = gone.dir_name.trim_start_matches("wj_pkg_").to_string();
        out.sigs.retain(|s| s.krate != krate);
        out.unserved.push(format!("WJ0222: package `{krate}`: its Rust half needs a sibling package whose Rust half the crate host does not serve; its externs stay unbridged"));
    }
    for c in &mut out.crates {
        for n in &c.needs {
            c.cargo_toml.push_str(&format!("{n} = {{ package = \"wj_pkg_{n}\", path = \"../wj_pkg_{n}\" }}\n"));
        }
    }
}

/// Does the hand-written Rust in `text` define the C symbol `name` (`pub extern "C" fn name(`)?
fn defines_extern(text: &str, name: &str) -> bool {
    let needle = format!("fn {name}(");
    text.match_indices(&needle).any(|(i, _)| {
        let before = &text[..i];
        before.trim_end().ends_with("extern \"C\"") || before.trim_end().ends_with("extern")
    })
}

/// The Windjammer packages a package's `wj.toml` declares (crate name, root): the one source of the edges.
fn declared_siblings(declares: &[crate::package::graph::DepNode]) -> Vec<(String, PathBuf)> {
    declares.iter().filter(|n| n.kind == crate::package::graph::DepKind::Windjammer).filter_map(|n| n.root.clone().map(|r| (n.crate_name(), r))).collect()
}

/// The Windjammer packages `dir`'s `Cargo.toml` links by path: (name, path as written, directory).
fn cargo_siblings(dir: &Path, cargo: &toml::Value) -> Vec<(String, String, PathBuf)> {
    let mut out = Vec::new();
    if let Some(deps) = cargo.get("dependencies").and_then(|d| d.as_table()) {
        for (name, spec) in deps {
            let Some(p) = spec.get("path").and_then(|p| p.as_str()) else { continue };
            let d = crate::package::graph::dep_path(dir, p);
            if crate::package::graph::is_windjammer_path_dep(&d) {
                out.push((name.clone(), p.to_string(), crate::package::graph::package_of_build_output(d)));
            }
        }
    }
    out
}

/// The path segments that follow `<sibling>::` in `texts` (code lines only), without repeats.
fn sibling_uses(texts: &[String], sibling: &str) -> Vec<String> {
    let needle = format!("{sibling}::");
    let mut out: Vec<String> = Vec::new();
    for t in texts {
        for line in t.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for (i, _) in line.match_indices(&needle) {
                let boundary = line[..i].chars().next_back().is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == ':'));
                if !boundary {
                    continue;
                }
                let seg: String = line[i + needle.len()..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                // `use db_types::{A, B}` names items, not a module
                let seg = if seg.is_empty() { "{..}".to_string() } else { seg };
                if !out.contains(&seg) {
                    out.push(seg);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_named_by_a_whole_path_segment() {
        let t = vec!["use crate::trace_ffi::frame_count\n".to_string()];
        assert!(names_module(&t, "trace_ffi"));
        assert!(!names_module(&t, "trace"));
        assert!(!names_module(&["use mycrate::trace_ffi::x".to_string()], "trace_ffi"));
    }

    #[test]
    fn an_extern_is_served_by_the_package_whose_ffi_defines_it() {
        let ffi = "#[no_mangle]\npub extern \"C\" fn wal_delete_ffi(p: FfiString) -> bool { true }\n";
        assert!(defines_extern(ffi, "wal_delete_ffi"));
        assert!(!defines_extern(ffi, "wal_delete"));
        assert!(!defines_extern(ffi, "other_ffi"));
    }

    #[test]
    fn sibling_uses_tell_ffi_modules_from_generated_items() {
        let t = vec!["use db_wire::ffi::http::post;\nuse db_types::{Key, Value};\n// db_other::x\nlet a = my_db_wire::q;\n".to_string()];
        assert_eq!(sibling_uses(&t, "db_wire"), vec!["ffi".to_string()]);
        assert_eq!(sibling_uses(&t, "db_types"), vec!["{..}".to_string()]);
        assert!(sibling_uses(&t, "db_other").is_empty());
    }

    #[test]
    fn inline_toml_keeps_tables_and_arrays() {
        let v: toml::Value = "x = { path = \"/a\", features = [\"web\"], default-features = false }".parse().unwrap();
        let s = inline(v.get("x").unwrap());
        assert!(s.contains("path = \"/a\"") && s.contains("features = [\"web\"]") && s.contains("default-features = false"), "{s}");
    }
}
