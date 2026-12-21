//! The rustc oracle behind convergence gate 2.
//!
//! Gate 2 asks "does rustc accept what `wj build` gives a user?". The artifact a user gets is a
//! whole crate: the generated `Cargo.toml` (its `[dependencies]`: `windjammer-runtime` with its
//! feature set, `serde`, ...), the entry file named by its `[lib]`/`[[bin]]`/`[[test]]` target, and
//! every sibling module file the compiler emitted next to it. This oracle reproduces exactly that
//! crate graph:
//!
//!   1. every distinct `[dependencies]` block is type-checked once per run with
//!      `cargo check --message-format=json` in a scratch package (so the runtime and its dependencies
//!      are real, resolved by cargo). Artifact locations come from cargo's own `compiler-artifact`
//!      messages, never from a directory layout (cargo's target/build-dir layout has changed);
//!   2. each emitted crate is then checked with ONE `rustc --emit=metadata` call that receives
//!      `--extern name=<that block's rmeta>` and `-L dependency=<dir of every built artifact>`, and that reads the
//!      entry file in place so `mod x;` finds the emitted sibling files.
//!
//! One cargo check per distinct dependency block (a handful per run), one rustc per program: much
//! cheaper than a `cargo check` per program, and the same crate graph. Nothing here falls back to a
//! bare `rustc`: a missing dependency build is a hard error, never a silent pass or a silent reject.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bin,
    Lib,
    Test,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub kind: Kind,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub targets: Vec<Target>,
    /// Text of the `[dependencies]` table (without the header), trimmed. Doubles as the group key.
    pub dependencies: String,
}

impl Manifest {
    /// Names of the direct dependencies as rustc spells them (`windjammer-runtime` -> `windjammer_runtime`).
    pub fn dependency_crates(&self) -> Vec<String> {
        self.dependencies
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, _)| k.trim().replace('-', "_"))
            .filter(|k| !k.is_empty())
            .collect()
    }
}

/// Reads the pieces of a `wj build` generated `Cargo.toml` the oracle needs. The format is the
/// compiler's own (one `key = "value"` per line, tables on their own lines), so a line scan is exact.
pub fn parse_manifest(toml: &str) -> Manifest {
    let mut m = Manifest::default();
    let mut section = String::new();
    let mut cur: Option<Target> = None;
    let flush = |cur: &mut Option<Target>, m: &mut Manifest| {
        if let Some(t) = cur.take() {
            if !t.path.is_empty() {
                m.targets.push(t);
            }
        }
    };
    let mut deps = Vec::new();
    for line in toml.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            flush(&mut cur, &mut m);
            section = l.to_string();
            let kind = match l {
                "[[bin]]" => Some(Kind::Bin),
                "[lib]" => Some(Kind::Lib),
                "[[test]]" => Some(Kind::Test),
                _ => None,
            };
            cur = kind.map(|kind| Target {
                kind,
                name: String::new(),
                path: String::new(),
            });
            continue;
        }
        if section == "[dependencies]" {
            if !l.is_empty() && !l.starts_with('#') {
                deps.push(l.to_string());
            }
        } else if let Some(t) = cur.as_mut() {
            if let Some((k, v)) = l.split_once('=') {
                let v = v.trim().trim_matches('"').to_string();
                match k.trim() {
                    "name" => t.name = v,
                    "path" => t.path = v,
                    _ => {}
                }
            }
        }
    }
    flush(&mut cur, &mut m);
    m.dependencies = deps.join("\n");
    m
}

/// A built dependency graph: what to hand rustc so the emitted crate resolves its imports.
#[derive(Clone, Debug)]
pub struct Deps {
    pub externs: Vec<(String, PathBuf)>,
    /// Directory of every artifact cargo built (direct and transitive), for `-L dependency=`.
    pub lib_dirs: Vec<PathBuf>,
}

/// Read cargo's `--message-format=json` stream: for each library-like `compiler-artifact`, its crate
/// name and output files. Everything about where files live comes from here.
pub fn parse_artifacts(stream: &str) -> Vec<(String, Vec<PathBuf>)> {
    let mut out = Vec::new();
    for line in stream.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["reason"] != "compiler-artifact" {
            continue;
        }
        let kinds: Vec<&str> = v["target"]["kind"]
            .as_array()
            .map(|a| a.iter().filter_map(|k| k.as_str()).collect())
            .unwrap_or_default();
        if !kinds
            .iter()
            .any(|k| ["lib", "rlib", "proc-macro", "dylib"].contains(k))
        {
            continue; // build scripts, bins, tests
        }
        let name = v["target"]["name"]
            .as_str()
            .unwrap_or_default()
            .replace('-', "_");
        let files = v["filenames"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.as_str())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        out.push((name, files));
    }
    out
}

/// Turn parsed artifacts into the externs for `crates` (the direct dependencies) and the `-L` dirs.
pub fn deps_from_artifacts(
    artifacts: &[(String, Vec<PathBuf>)],
    crates: &[String],
) -> Result<Deps, String> {
    let is_meta = |p: &PathBuf| p.extension().is_some_and(|e| e == "rmeta");
    let mut externs = Vec::new();
    for c in crates {
        let mut cands: Vec<PathBuf> = artifacts
            .iter()
            .filter(|(n, _)| n == c)
            .flat_map(|(_, fs)| fs.iter().cloned())
            .filter(|p| {
                ["rmeta", "rlib", "so", "dylib", "dll"]
                    .contains(&p.extension().and_then(|e| e.to_str()).unwrap_or(""))
            })
            .collect();
        if cands.iter().any(is_meta) {
            cands.retain(is_meta);
        }
        cands.sort();
        cands.dedup();
        match cands.len() {
            1 => externs.push((c.clone(), cands.remove(0))),
            0 => return Err(format!("cargo reported no artifact for dependency `{c}`")),
            n => {
                return Err(format!(
                    "cargo reported {n} candidate artifacts for dependency `{c}`: {cands:?}"
                ))
            }
        }
    }
    let mut lib_dirs: Vec<PathBuf> = artifacts
        .iter()
        .flat_map(|(_, fs)| fs.iter())
        .filter_map(|f| f.parent().map(Path::to_path_buf))
        .collect();
    lib_dirs.sort();
    lib_dirs.dedup();
    Ok(Deps { externs, lib_dirs })
}

/// Build (check) every distinct `[dependencies]` block once. `scratch` must outlive the result.
/// `lockfile` seeds cargo's resolution so versions match the repo and nothing is fetched needlessly.
pub fn build_deps(
    blocks: &[(String, Vec<String>)],
    scratch: &Path,
    lockfile: Option<&Path>,
) -> Result<BTreeMap<String, Deps>, String> {
    let mut out = BTreeMap::new();
    for (i, (block, crates)) in blocks.iter().enumerate() {
        let dir = scratch.join(format!("deps{i}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"wj-gate-deps\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n\n\
                 [lib]\npath = \"lib.rs\"\n\n[dependencies]\n{block}\n"
            ),
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(dir.join("lib.rs"), "").map_err(|e| e.to_string())?;
        if let Some(l) = lockfile {
            let _ = std::fs::copy(l, dir.join("Cargo.lock"));
        }
        let target = dir.join("target");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let o = Command::new(cargo)
            .args(["check", "--quiet", "--message-format=json", "--target-dir"])
            .arg(&target)
            .current_dir(&dir)
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .map_err(|e| format!("cannot run cargo for the oracle's dependency graph: {e}"))?;
        if !o.status.success() {
            return Err(format!(
                "oracle dependency graph failed to build ({}):\n{}",
                block.replace('\n', "; "),
                String::from_utf8_lossy(&o.stderr)
            ));
        }
        let artifacts = parse_artifacts(&String::from_utf8_lossy(&o.stdout));
        let d = deps_from_artifacts(&artifacts, crates)
            .map_err(|e| format!("{e} (dependency block: {})", block.replace('\n', "; ")))?;
        out.insert(block.clone(), d);
    }
    Ok(out)
}

/// Check one emitted crate exactly as cargo would build its targets, with the real dependency graph.
/// `crate_dir` holds the `wj build` output (`Cargo.toml` plus every emitted `.rs`).
pub fn check_crate(crate_dir: &Path, deps: &BTreeMap<String, Deps>) -> Result<(), String> {
    let manifest_text = std::fs::read_to_string(crate_dir.join("Cargo.toml"))
        .map_err(|e| format!("no Cargo.toml: {e}"))?;
    let m = parse_manifest(&manifest_text);
    if m.targets.is_empty() {
        return Err("emitted crate has no build target".into());
    }
    let d = deps
        .get(&m.dependencies)
        .ok_or("dependency graph was not built for this crate")?;
    let scratch = std::env::temp_dir().join(format!(
        "wj-gate-oracle-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let mut result = Ok(());
    for t in &m.targets {
        let mut cmd = Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()));
        cmd.args(["--edition", "2021", "--emit=metadata", "-A", "warnings"]);
        // The generated manifest's [lints.rust] table.
        cmd.args(["-A", "arithmetic_overflow", "-A", "unconditional_panic"]);
        cmd.args(["--crate-name", &t.name.replace('-', "_")]);
        match t.kind {
            Kind::Bin => cmd.args(["--crate-type", "bin"]),
            Kind::Lib => cmd.args(["--crate-type", "lib"]),
            Kind::Test => cmd.args(["--crate-type", "bin", "--test"]),
        };
        for dir in &d.lib_dirs {
            cmd.arg("-L").arg(format!("dependency={}", dir.display()));
        }
        for (name, path) in &d.externs {
            cmd.arg("--extern")
                .arg(format!("{name}={}", path.display()));
        }
        cmd.arg("-o")
            .arg(scratch.join("out.rmeta"))
            .arg(crate_dir.join(&t.path));
        let o = cmd.output().map_err(|e| format!("cannot run rustc: {e}"))?;
        if !o.status.success() {
            let err = String::from_utf8_lossy(&o.stderr);
            result = Err(err
                .lines()
                .find(|l| l.starts_with("error"))
                .unwrap_or("error")
                .to_string());
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    result
}
