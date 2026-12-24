// consumes: tests/effects/vectors.json, crates/windjammer-runtime/src/caps_core, std/runtime/js/wj_std.mjs, std/runtime/go/wj_std.go
//! Conformance vectors for the capability model (ADR-0021): one table, every implementation.
//!
//! * Rust: the shared model (`caps_core`, used by the compiler, the interpreter and compiled programs);
//! * JavaScript: `std/runtime/js/wj_std.mjs` (run with node, when installed);
//! * Go: `std/runtime/go/wj_std.go` (run with go, when installed).
//! A port that disagrees on any case fails here, so Go and JS cannot drift from the Rust model.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;
use windjammer::ir::effect_facts::{EffectKind, Grant};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn vectors() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(root().join("tests/effects/vectors.json")).unwrap()).unwrap()
}

fn grant_of(case: &serde_json::Value, proj: &str) -> Grant {
    let mut g = Grant::sandbox(Path::new(proj));
    for (name, pats) in case["allow"].as_object().unwrap() {
        let kind = EffectKind::parse_builtin(name).unwrap_or_else(|| EffectKind::User(name.clone()));
        let pats = pats.as_array().unwrap();
        if pats.is_empty() {
            g.declare_empty(kind.clone());
        }
        for p in pats {
            g.allow(kind.clone(), p.as_str().unwrap());
        }
    }
    for d in case["deny"].as_array().unwrap() {
        g.deny(EffectKind::parse_builtin(d.as_str().unwrap()).unwrap());
    }
    g
}

#[test]
fn rust_model_agrees_with_the_vectors() {
    let v = vectors();
    let proj = v["root"].as_str().unwrap();
    let mut failures = Vec::new();
    let cases = v["cases"].as_array().unwrap();
    for c in cases {
        let g = grant_of(c, proj);
        let kind = EffectKind::parse_builtin(c["kind"].as_str().unwrap()).unwrap();
        let got = if g.check(&kind, c["resource"].as_str()).is_ok() { "allow" } else { "deny" };
        if got != c["expect"].as_str().unwrap() {
            failures.push(format!("{}: want {}, got {got}", c["name"], c["expect"]));
        }
    }
    assert!(cases.len() >= 60, "{} vectors", cases.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The rows of `caps_core/protected_fold.txt`: code point, letter.
fn protected_fold() -> Vec<(u32, char)> {
    std::fs::read_to_string(
        root().join("crates/windjammer-runtime/src/caps_core/protected_fold.txt"),
    )
    .unwrap()
    .lines()
    .filter(|l| !l.starts_with('#'))
    .map(|l| {
        let (code, letter) = l.split_once(' ').unwrap();
        (
            u32::from_str_radix(code, 16).unwrap(),
            letter.parse().unwrap(),
        )
    })
    .collect()
}

/// The rows of the copy a portable runtime carries, from the line that starts with `open` to its closing line.
fn fold_copy(file: &str, open: &str) -> Vec<(u32, char)> {
    let text = std::fs::read_to_string(root().join(file)).unwrap();
    text.lines()
        .skip_while(|l| !l.starts_with(open))
        .skip(1)
        .take_while(|l| !l.starts_with(['}', ']']))
        .map(|l| {
            let code = l
                .split("0x")
                .nth(1)
                .unwrap_or_else(|| panic!("{file}: not a fold row: {l}"));
            let code = code.split(|c: char| !c.is_ascii_hexdigit()).next().unwrap();
            let letter = l
                .split(['\'', '"'])
                .nth(1)
                .unwrap_or_else(|| panic!("{file}: no letter: {l}"));
            (
                u32::from_str_radix(code, 16).unwrap(),
                letter.parse().unwrap(),
            )
        })
        .collect()
}

/// One table decides which spellings are protected names; the Go and JavaScript runtimes ship as single files, so each
/// carries a copy, and a copy that differs in any row fails here.
#[test]
fn the_portable_runtimes_carry_the_shared_protected_name_table() {
    let want = protected_fold();
    assert!(!want.is_empty());
    assert_eq!(
        fold_copy("std/runtime/go/wj_std.go", "var wjCapProtectedFold = "),
        want,
        "wj_std.go"
    );
    assert_eq!(
        fold_copy("std/runtime/js/wj_std.mjs", "const capsProtectedFold = "),
        want,
        "wj_std.mjs"
    );
}

/// The table is complete for the Unicode version of this toolchain: every character whose case mapping lands on a
/// letter of a protected name has a row, and no row is for anything else.
#[test]
fn the_protected_name_table_has_every_character_that_folds_to_a_protected_letter() {
    let names = "wj.toml .wj-capabilities.lock";
    let mut want = Vec::new();
    for c in (char::MIN..=char::MAX).filter(|c| !names.contains(*c)) {
        // upper, then lower: the long s and the dotless i reach ASCII only through their capitals. The dotted capital I
        // lowers to an `i` and a combining dot.
        let folded = c.to_uppercase().to_string().to_lowercase();
        let folded = folded.strip_suffix('\u{307}').unwrap_or(&folded);
        let mut letters = folded.chars();
        if let (Some(l), None) = (letters.next(), letters.next()) {
            if names.contains(l) {
                want.push((c as u32, l));
            }
        }
    }
    let mut have = protected_fold();
    have.sort_unstable();
    assert_eq!(have, want);
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg(if tool == "go" { "version" } else { "--version" }).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn javascript_runtime_agrees_with_the_vectors() {
    if !have("node") {
        eprintln!("node not installed: skipping the JavaScript vectors");
        return;
    }
    let dir = Scratch::new("vec_js");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["wj_core.mjs", "wj_std.mjs"] {
        std::fs::copy(root().join("std/runtime/js").join(f), dir.join(f)).unwrap();
    }
    std::fs::write(
        dir.join("run.mjs"),
        r#"import { readFileSync } from "node:fs";
import { $caps_vector } from "./wj_std.mjs";
const v = JSON.parse(readFileSync(process.argv[2], "utf8"));
const out = [];
for (const c of v.cases) {
  if (!c.portable) continue;
  const spec = { root: v.root, allow: Object.fromEntries(Object.entries(c.allow).map(([k, p]) => [k, p])), deny: c.deny };
  const got = $caps_vector(spec, c.kind, c.resource === null ? undefined : c.resource);
  if (got !== c.expect) out.push(`${c.name}: want ${c.expect}, got ${got}`);
}
console.log(out.join("\n"));
"#,
    )
    .unwrap();
    let out = Command::new("node").arg(dir.join("run.mjs")).arg(root().join("tests/effects/vectors.json")).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "node failed: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.trim().is_empty(), "the JavaScript runtime disagrees with the Rust model:\n{text}");
}

#[test]
fn go_runtime_agrees_with_the_vectors() {
    if !have("go") {
        eprintln!("go not installed: skipping the Go vectors");
        return;
    }
    let dir = Scratch::new("vec_go");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["wj_core.go", "wj_std.go"] {
        std::fs::copy(root().join("std/runtime/go").join(f), dir.join(f)).unwrap();
    }
    std::fs::write(dir.join("go.mod"), "module vectors\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("main.go"),
        r#"package main

import (
	"encoding/json"
	"fmt"
	"os"
)

type vcase struct {
	Name     string              `json:"name"`
	Allow    map[string][]string `json:"allow"`
	Deny     []string            `json:"deny"`
	Kind     string              `json:"kind"`
	Resource *string             `json:"resource"`
	Expect   string              `json:"expect"`
	Portable bool                `json:"portable"`
}

func main() {
	data, _ := os.ReadFile(os.Args[1])
	var v struct {
		Root  string  `json:"root"`
		Cases []vcase `json:"cases"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		fmt.Println("bad json:", err)
		os.Exit(2)
	}
	for _, c := range v.Cases {
		if !c.Portable {
			continue
		}
		got := wjstd_caps_vector(wjCapSpec{Root: v.Root, Allow: c.Allow, Deny: c.Deny}, c.Kind, c.Resource)
		if got != c.Expect {
			fmt.Printf("%s: want %s, got %s\n", c.Name, c.Expect, got)
		}
	}
}
"#,
    )
    .unwrap();
    let out = Command::new("go").arg("run").arg(".").arg(root().join("tests/effects/vectors.json")).current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "go failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.trim().is_empty(), "the Go runtime disagrees with the Rust model:\n{text}");
}

/// Windows: a drive-relative path with `..` (`C:..\x`) and a rooted path with no drive (`\x`) resolve the way
/// the OS opens them, outside a `./**` grant rooted at the current directory. Before the fix the Go port joined both
/// under the current directory and allowed them. A drive-relative path that stays inside (`C:sub\y`) is allowed.
#[cfg(windows)]
#[test]
fn go_drive_relative_dotdot_leaves_the_scope() {
    if !have("go") {
        eprintln!("go not installed: skipping the Go drive-relative cases");
        return;
    }
    let dir = Scratch::new("vec_go_drive");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for f in ["wj_core.go", "wj_std.go"] {
        std::fs::copy(root().join("std/runtime/go").join(f), dir.join(f)).unwrap();
    }
    std::fs::write(dir.join("go.mod"), "module vectors\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("main.go"),
        r#"package main

import (
	"fmt"
	"os"
	"path/filepath"
)

func main() {
	cwd, _ := os.Getwd()
	drive := filepath.VolumeName(cwd)
	spec := wjCapSpec{Root: cwd, Allow: map[string][]string{"fs.read": {"./**"}}}
	for _, c := range [][2]string{
		{drive + `..\wj-escape-probe.txt`, "deny"},
		{`\wj-escape-probe.txt`, "deny"},
		{drive + `sub\y.txt`, "allow"},
	} {
		res := c[0]
		if got := wjstd_caps_vector(spec, "fs.read", &res); got != c[1] {
			fmt.Printf("%s: want %s, got %s\n", res, c[1], got)
		}
	}
	fmt.Println("ran 3 cases")
}
"#,
    )
    .unwrap();
    let out = Command::new("go").arg("run").arg(".").current_dir(&dir).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "go failed: {text}{}", String::from_utf8_lossy(&out.stderr));
    eprintln!("go drive-relative: {}", text.trim());
    assert_eq!(text.trim(), "ran 3 cases", "the Go runtime lets a drive-relative or rooted path out of ./**");
}
