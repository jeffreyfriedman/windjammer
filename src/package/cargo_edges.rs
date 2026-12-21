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

/// The Windjammer packages `dir`'s parsed `Cargo.toml` links by path.
pub fn cargo_links(dir: &Path, cargo: &toml::Value) -> Vec<CargoLink> {
    let mut out: Vec<CargoLink> = Vec::new();
    for table in tables(cargo) {
        for (key, spec) in table {
            let Some(p) = spec.get("path").and_then(|p| p.as_str()) else {
                continue;
            };
            let d = graph::dep_path(dir, p);
            if graph::is_windjammer_path_dep(&d) {
                let link = CargoLink {
                    key: key.clone(),
                    path: p.to_string(),
                    root: canon(&graph::package_of_build_output(d)),
                };
                if !out.contains(&link) {
                    out.push(link);
                }
            }
        }
    }
    out
}

/// WJ0221 for one package: each Windjammer package its `Cargo.toml` links that its `wj.toml` (`declares`) does not.
pub fn undeclared(krate: &str, dir: &Path, declares: &[DepNode]) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    let Ok(cargo) = text.parse::<toml::Value>() else {
        return Vec::new();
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
                "WJ0221: package `{krate}`: its Cargo.toml links the Windjammer package `{}` ({}) but its wj.toml does not declare it; add `{} = {{ path = \"{}\" }}` under [dependencies] in {}",
                l.key,
                l.path,
                l.key,
                l.path,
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
}
