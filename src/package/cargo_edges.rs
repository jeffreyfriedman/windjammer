//! The Cargo half of a package's dependency edges (WJ0221).
//!
//! A hybrid package has two manifests: `wj.toml` (what the Windjammer code imports) and `Cargo.toml` (what its
//! hand-written Rust links). A Windjammer package the Cargo manifest links but `wj.toml` does not declare is built by
//! one loop and not the other, so every loop refuses it: `wj build`, `wj check` and the interpreter all call
//! [`check`] (or [`problems`] on a graph they already hold).
//!
//! Every dependency table that reaches the compiled build is read: `[dependencies]`, `[build-dependencies]` and each
//! `[target.<cfg>.dependencies]` / `[target.<cfg>.build-dependencies]`. `[dev-dependencies]` are left out on purpose:
//! a build never links them (the same rule `package_graph(.., false)` follows).

use super::graph::{self, DepKind, DepNode, PackageGraph};
use std::path::{Path, PathBuf};

/// One Windjammer package a `Cargo.toml` links by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoLink {
    /// The name Rust code uses for it: the Cargo dependency key.
    pub key: String,
    /// The path as written.
    pub path: String,
    /// The package directory, canonical.
    pub root: PathBuf,
}

pub fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The dependency tables of a parsed `Cargo.toml` that reach a build.
fn tables(cargo: &toml::Value) -> Vec<&toml::value::Table> {
    let mut out = Vec::new();
    for t in ["dependencies", "build-dependencies"] {
        out.extend(cargo.get(t).and_then(|d| d.as_table()));
    }
    if let Some(targets) = cargo.get("target").and_then(|t| t.as_table()) {
        for spec in targets.values() {
            for t in ["dependencies", "build-dependencies"] {
                out.extend(spec.get(t).and_then(|d| d.as_table()));
            }
        }
    }
    out
}

/// The Windjammer package a Cargo dependency `spec` of the package at `dir` links by path: `(the path as written,
/// the package directory, canonical)`. `None` for a dependency that is not a path to a Windjammer package. The one
/// rule for "this Cargo entry is a Windjammer package": the host's manifest writer and WJ0221 both ask it.
pub fn windjammer_link(dir: &Path, spec: &toml::Value) -> Option<(String, PathBuf)> {
    let p = spec.get("path").and_then(|p| p.as_str())?;
    let d = graph::dep_path(dir, p);
    if graph::is_windjammer_path_dep(&d) {
        return Some((p.to_string(), canon(&graph::package_of_build_output(d))));
    }
    generated_by(dir, &d).map(|root| (p.to_string(), canon(&root)))
}

/// The Windjammer package whose generated Rust crate `d` is. Decided by declaration: `d` is a generated crate only
/// when its `Cargo.toml` carries the generator's marker (`project_paths::generated_by_wj`), or when it has no
/// manifest yet (an output directory not built), and its package is the nearest enclosing Windjammer package, at any
/// depth and whatever the output directory is called. A hand-written crate that sits inside a package directory is
/// an ordinary Rust dependency. `None` as well when the dependent package `dependent` itself lives in that package:
/// its own sub-crates are not links to it.
fn generated_by(dependent: &Path, d: &Path) -> Option<PathBuf> {
    if d.join("Cargo.toml").exists() && !crate::project_paths::generated_by_wj(d) {
        return None;
    }
    let d = resolved(d);
    let owner = d
        .ancestors()
        .skip(1)
        .find(|a| graph::is_windjammer_path_dep(a))?;
    let (owner_c, dependent_c) = (canon(owner), canon(dependent));
    (!dependent_c.starts_with(&owner_c)).then_some(owner_c)
}

/// `p` with `.` and `..` resolved, so walking its ancestors never climbs back through the directory a `../` left:
/// canonical when it exists, otherwise each `..` taken against the canonical path before it (an unbuilt output
/// directory does not exist yet).
fn resolved(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let mut out = PathBuf::new();
    for part in p.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out = canon(&out);
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The Windjammer packages `dir`'s parsed `Cargo.toml` links by path.
pub fn cargo_links(dir: &Path, cargo: &toml::Value) -> Vec<CargoLink> {
    let mut out: Vec<CargoLink> = Vec::new();
    for table in tables(cargo) {
        for (key, spec) in table {
            if let Some((path, root)) = windjammer_link(dir, spec) {
                let link = CargoLink {
                    key: key.clone(),
                    path,
                    root,
                };
                if !out.contains(&link) {
                    out.push(link);
                }
            }
        }
    }
    out
}

/// `path` relative to the directory `from`, written with forward slashes (the form `Cargo.toml` and `wj.toml` take on
/// every OS); `to` itself when the two share no root (another drive). Compared as text after the same sanitizing the
/// compiled build applies, so a Windows path is handled the same on every host.
fn relative_to(from: &Path, to: &Path) -> String {
    use crate::cargo_toml::dependency_management::sanitize_path_for_toml;
    let (from, to) = (sanitize_path_for_toml(from), sanitize_path_for_toml(to));
    let parts = |s: &str| -> Vec<String> {
        s.split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .map(str::to_string)
            .collect()
    };
    let (f, t) = (parts(&from), parts(&to));
    // a rooted Unix path shares the root `/`; anything else (a drive) must start with the same first part
    let root = |s: &str, p: &[String]| {
        if s.starts_with('/') {
            Some("/".to_string())
        } else {
            p.first().cloned()
        }
    };
    let same_root = root(&from, &f) == root(&to, &t);
    if !same_root {
        return to;
    }
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let mut up: Vec<String> = vec!["..".to_string(); f.len() - common];
    up.extend(t[common..].iter().cloned());
    if up.is_empty() {
        ".".to_string()
    } else {
        up.join("/")
    }
}

/// The `wj.toml` line that declares `link` for the package at `dir`: the package directory (`link.root`, never a
/// `../sib/build` output directory), relative to the package, quoted as a TOML string.
pub fn declaration_line(dir: &Path, link: &CargoLink) -> String {
    use crate::cargo_toml::dependency_management::toml_str;
    let rel = relative_to(&canon(dir), &link.root);
    format!("{} = {{ path = {} }}", toml_key(&link.key), toml_str(&rel))
}

/// A dependency key as a TOML key: bare when it is one (`wj-config`), quoted otherwise.
fn toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        key.to_string()
    } else {
        crate::cargo_toml::dependency_management::toml_str(key)
    }
}

/// WJ0221 for one package: each Windjammer package its `Cargo.toml` links that its `wj.toml` (`declares`) does not.
/// A `Cargo.toml` that exists but cannot be read or parsed is an error naming the file: nothing can be said about
/// what it links, and a check that passes then would let the undeclared edge through.
pub fn undeclared(krate: &str, dir: &Path, declares: &[DepNode]) -> Vec<String> {
    let manifest = dir.join("Cargo.toml");
    if !manifest.is_file() {
        return Vec::new();
    }
    let cargo = match std::fs::read_to_string(&manifest)
        .map_err(|e| e.to_string())
        .and_then(|t| t.parse::<toml::Value>().map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            return vec![format!(
                "package `{krate}`: {} cannot be read as a manifest, so the Windjammer packages it links are unknown: {e}",
                manifest.display()
            )]
        }
    };
    let declared: Vec<PathBuf> = declares
        .iter()
        .filter(|n| n.kind == DepKind::Windjammer)
        .filter_map(|n| n.root.as_deref().map(canon))
        .collect();
    cargo_links(dir, &cargo)
        .into_iter()
        .filter(|l| !declared.contains(&l.root))
        .map(|l| {
            format!(
                "WJ0221: package `{krate}`: its Cargo.toml links the Windjammer package `{}` ({}) but its wj.toml does not declare it; add `{}` under [dependencies] in {}",
                l.key,
                l.path,
                declaration_line(dir, &l),
                dir.join("wj.toml").display()
            )
        })
        .collect()
}

/// WJ0221 for the project at `root` and every Windjammer package it reaches, from a graph already resolved.
pub fn problems(root: &Path, graph: &PackageGraph) -> Vec<String> {
    let own = crate::module_system::project::own_lib_name(root).unwrap_or_else(|| {
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    });
    let mut out = undeclared(&own, root, &graph.declares);
    for step in &graph.steps {
        out.extend(undeclared(
            &step.node.crate_name(),
            &step.dir,
            &step.declares,
        ));
    }
    out
}

/// The check `wj build` and `wj check` run: the graph of the project at `root` must resolve (its error is the
/// answer, never an empty graph) and every Cargo link must be declared. A project without a `wj.toml` has no edges.
pub fn check(root: &Path) -> Result<(), String> {
    if !root.join("wj.toml").is_file() {
        return Ok(());
    }
    let graph = graph::package_graph(root, false).map_err(|e| {
        format!(
            "the package graph of {} does not resolve: {e}",
            root.display()
        )
    })?;
    let found = problems(root, &graph);
    if found.is_empty() {
        Ok(())
    } else {
        Err(found.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, body: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn sibling(root: &Path) {
        write(
            &root.join("sib/wj.toml"),
            "[package]\nname = \"sib\"\nversion = \"0.1.0\"\n\n[lib]\n",
        );
        write(
            &root.join("sib/src/mod.wj"),
            "pub fn one() -> int {\n    1\n}\n",
        );
    }

    fn app(root: &Path, cargo_deps: &str, wj_deps: &str) -> PathBuf {
        sibling(root);
        let dir = root.join("app");
        write(
            &dir.join("wj.toml"),
            &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[lib]\n{wj_deps}"),
        );
        write(
            &dir.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{cargo_deps}"
            ),
        );
        write(&dir.join("src/mod.wj"), "pub fn two() -> int {\n    2\n}\n");
        dir
    }

    #[test]
    fn every_dependency_table_that_reaches_a_build_is_read() {
        let tmp = tempfile::TempDir::new().unwrap();
        for table in [
            "dependencies",
            "build-dependencies",
            "target.'cfg(unix)'.dependencies",
            "target.'cfg(windows)'.build-dependencies",
        ] {
            let dir = app(
                tmp.path(),
                &format!("\n[{table}]\nsib = {{ path = \"../sib\" }}\n"),
                "",
            );
            let err = check(&dir).expect_err(table);
            assert!(
                err.contains("WJ0221") && err.contains("`sib`"),
                "{table}: {err}"
            );
        }
    }

    #[test]
    fn dev_dependencies_never_reach_a_build_and_are_not_read() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dev-dependencies]\nsib = { path = \"../sib\" }\n",
            "",
        );
        assert!(check(&dir).is_ok());
    }

    #[test]
    fn a_declared_edge_passes_whichever_table_links_it() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[target.'cfg(unix)'.dependencies]\nsib = { path = \"../sib\" }\n",
            "\n[dependencies]\nsib = { path = \"../sib\" }\n",
        );
        assert!(check(&dir).is_ok(), "{:?}", check(&dir));
    }

    /// A graph that does not resolve is reported as itself, not as a manifest with no declarations.
    #[test]
    fn an_unresolvable_graph_is_its_own_error_not_a_false_wj0221() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dependencies]\nsib = { path = \"../sib\" }\n",
            "\n[dependencies]\nsib = { path = \"../sib\" }\n",
        );
        // sib's own manifest is broken: the walk fails
        write(&tmp.path().join("sib/wj.toml"), "[package\nname = ");
        let err = check(&dir).expect_err("the walk must fail");
        assert!(
            err.contains("does not resolve") && !err.contains("WJ0221"),
            "{err}"
        );
    }

    fn suggested_path(line: &str) -> String {
        let v: toml::Value = line.parse().unwrap_or_else(|e| panic!("{line}: {e}"));
        let (_, spec) = v.as_table().unwrap().iter().next().unwrap();
        spec.get("path").unwrap().as_str().unwrap().to_string()
    }

    /// The fix line names the package directory, never the `build` output directory the Cargo.toml path pointed at.
    #[test]
    fn the_fix_line_suggests_the_package_directory_not_its_build_output() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dependencies]\nsib = { path = \"../sib/build\" }\n",
            "",
        );
        write(
            &tmp.path().join("sib/build/Cargo.toml"),
            "[package]\nname = \"sib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        let err = check(&dir).expect_err("undeclared");
        assert!(
            err.contains("WJ0221") && err.contains("../sib/build"),
            "{err}"
        );
        let line = err
            .split('`')
            .find(|p| p.starts_with("sib = "))
            .unwrap_or_else(|| panic!("{err}"));
        assert_eq!(suggested_path(line), "../sib", "{err}");
    }

    /// Windows-shaped paths give a valid TOML line with the right path, on every OS (the path work is textual).
    #[test]
    fn the_fix_line_for_a_windows_shaped_path_parses_with_the_right_path() {
        let link = |root: &str| CargoLink {
            key: "sib".to_string(),
            path: "..\\sib".to_string(),
            root: PathBuf::from(root),
        };
        let line = declaration_line(Path::new("C:\\x\\app"), &link("C:\\x\\sib"));
        assert_eq!(suggested_path(&line), "../sib", "{line}");
        let line = declaration_line(Path::new("C:\\x\\app"), &link("\\\\?\\C:\\x\\sib"));
        assert_eq!(suggested_path(&line), "../sib", "{line}");
        // another drive: the absolute path, forward slashes, still valid TOML
        let line = declaration_line(Path::new("C:\\x\\app"), &link("D:\\y\\sib"));
        assert_eq!(suggested_path(&line), "D:/y/sib", "{line}");
    }

    /// A hyphenated key is reported by its own name, and declaring it clears the report. Nothing normalizes the text.
    #[test]
    fn a_hyphenated_key_is_undeclared_until_it_is_declared() {
        let tmp = tempfile::TempDir::new().unwrap();
        write(
            &tmp.path().join("wj-config/wj.toml"),
            "[package]\nname = \"wj-config\"\nversion = \"0.1.0\"\n\n[lib]\n",
        );
        write(
            &tmp.path().join("wj-config/src/mod.wj"),
            "pub fn one() -> int {\n    1\n}\n",
        );
        let cargo = "\n[dependencies]\nwj-config = { path = \"../wj-config\" }\n";
        let dir = app(tmp.path(), cargo, "");
        let err = check(&dir).expect_err("undeclared");
        assert!(
            err.contains("WJ0221")
                && err.contains("`wj-config`")
                && err.contains("wj-config = { path = \"../wj-config\" }"),
            "{err}"
        );
        let dir = app(
            tmp.path(),
            cargo,
            "\n[dependencies]\nwj-config = { path = \"../wj-config\" }\n",
        );
        assert!(check(&dir).is_ok(), "{:?}", check(&dir));
    }

    /// A sibling's generated crate is recognized wherever its output directory is, by the package that contains it,
    /// not by the directory's name; a package's own sub-crate is not a link.
    #[test]
    fn a_generated_crate_in_any_output_directory_is_its_packages_link() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dependencies]\nsib = { path = \"../sib/out/rust\" }\nown = { path = \"vendored\" }\n",
            "",
        );
        write(
            &tmp.path().join("sib/out/rust/Cargo.toml"),
            &generated_manifest("sib"),
        );
        write(
            &dir.join("vendored/Cargo.toml"),
            "[package]\nname = \"own\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        let err = check(&dir).expect_err("undeclared");
        assert!(err.contains("`sib`") && !err.contains("`own`"), "{err}");
        let line = err.split('`').find(|p| p.starts_with("sib = ")).unwrap();
        assert_eq!(suggested_path(line), "../sib", "{err}");
    }

    /// A `Cargo.toml` as `wj build` writes it: carries the generator's marker.
    fn generated_manifest(name: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{}",
            crate::project_paths::generated_marker_section()
        )
    }

    /// A generated crate is its package's link at any depth under the package: no depth cap.
    #[test]
    fn a_generated_crate_deep_in_a_package_is_its_packages_link() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dependencies]\nsib = { path = \"../sib/target/out/gen/rust\" }\n",
            "",
        );
        write(
            &tmp.path().join("sib/target/out/gen/rust/Cargo.toml"),
            &generated_manifest("sib"),
        );
        let err = check(&dir).expect_err("undeclared");
        let line = err.split('`').find(|p| p.starts_with("sib = ")).unwrap();
        assert_eq!(suggested_path(line), "../sib", "{err}");
    }

    /// A hand-written Rust crate that sits inside another package's directory is an ordinary Rust dependency, not
    /// that package's generated crate: its manifest has no generator marker.
    #[test]
    fn a_hand_written_crate_inside_a_package_is_not_its_link() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(
            tmp.path(),
            "\n[dependencies]\nffi-sys = { path = \"../sib/ffi-sys\" }\nx = { path = \"../sib/vendor/x\" }\n",
            "",
        );
        for (krate, name) in [("sib/ffi-sys", "ffi-sys"), ("sib/vendor/x", "x")] {
            write(
                &tmp.path().join(krate).join("Cargo.toml"),
                &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            );
        }
        assert!(check(&dir).is_ok(), "{:?}", check(&dir));
    }

    /// A Cargo.toml that exists but does not parse is an error naming the file, never a pass.
    #[test]
    fn a_cargo_toml_that_does_not_parse_is_an_error_naming_the_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = app(tmp.path(), "", "");
        write(&dir.join("Cargo.toml"), "[package\nname = \n");
        let err = check(&dir).expect_err("a manifest that cannot be read");
        assert!(
            err.contains("Cargo.toml") && err.contains("cannot be read as a manifest"),
            "{err}"
        );
    }
}
