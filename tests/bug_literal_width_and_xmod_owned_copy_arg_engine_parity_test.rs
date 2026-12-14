#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
))]

//! ADR-0022 parity regressions: the interpreter and the compiled program print the same output.
//!
//! 1. An untyped integer literal compared with a typed operand takes that operand's type:
//!    `bytes[i] == 10` over `sql.as_bytes().to_vec()` is a `u8` comparison, not `i64`.
//! 2. A formal the callee declares by value (`find(self, id: Id)`) receives the argument by
//!    value when the callee lives in another module (`registry.find(parent.parent_id)`).

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write_files(dir: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    for (name, body) in files {
        fs::write(dir.join(name), body).unwrap();
    }
}

fn interpreted(dir: &Path) -> String {
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint"])
        .arg(dir.join("main.wj"))
        .output()
        .expect("wj run --interpret");
    assert!(o.status.success(), "interpreter failed:\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// Build `dir` to Rust, compile `main.rs` with rustc (declaring the sibling modules at the
/// crate root), run it, and return its stdout.
fn compiled(dir: &Path, modules: &[&str]) -> String {
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("out");
    let b = Command::new(WJ)
        .arg("build")
        .arg(dir)
        .arg("-o")
        .arg(&out)
        .args(["--no-cargo", "--no-lint"])
        .output()
        .expect("wj build");
    assert!(b.status.success(), "wj build failed:\n{}", String::from_utf8_lossy(&b.stderr));
    let main_rs = fs::read_to_string(out.join("main.rs")).expect("main.rs");
    let decls: String = modules.iter().map(|m| format!("#[path = \"{m}.rs\"] mod {m};\n")).collect();
    fs::write(out.join("root.rs"), format!("{decls}{main_rs}")).unwrap();
    let bin = tmp.path().join("prog");
    let c = Command::new("rustc")
        .arg(out.join("root.rs"))
        .arg("-o")
        .arg(&bin)
        .args(["--edition", "2021", "-A", "warnings"])
        .output()
        .expect("rustc");
    assert!(c.status.success(), "generated Rust does not compile:\n{}", String::from_utf8_lossy(&c.stderr));
    let r = Command::new(&bin).output().unwrap();
    assert!(r.status.success());
    String::from_utf8_lossy(&r.stdout).to_string()
}

#[test]
fn untyped_literal_compared_with_to_vec_byte_takes_u8_in_both_engines() {
    let tmp = TempDir::new().unwrap();
    write_files(
        tmp.path(),
        &[(
            "main.wj",
            r#"
fn count_newlines(sql: string) -> usize {
    let bytes = sql.as_bytes().to_vec()
    let mut n: usize = 0
    let mut i: usize = 0
    while i < bytes.len() {
        if bytes[i] == 10 {
            n += 1
        }
        i += 1
    }
    n
}

fn main() {
    println("${count_newlines("a\nb\nc")}")
}
"#,
        )],
    );
    let want = interpreted(tmp.path());
    assert_eq!(want.trim(), "2");
    assert_eq!(compiled(tmp.path(), &[]), want);
}

#[test]
fn cross_module_by_value_copy_struct_field_arg_is_not_borrowed_in_both_engines() {
    let tmp = TempDir::new().unwrap();
    write_files(
        tmp.path(),
        &[
            ("ids.wj", "pub struct Id {\n    pub value: u32,\n}\n"),
            (
                "parent.wj",
                "use crate::ids::Id\n\npub struct Parent {\n    pub parent_id: Id,\n    pub fork: u32,\n}\n",
            ),
            (
                "branch.wj",
                "use crate::ids::Id\nuse crate::parent::Parent\n\npub struct Branch {\n    pub branch_id: Id,\n    pub parent: Parent?,\n    pub wal: Vec<u32>,\n}\n",
            ),
            (
                "registry.wj",
                r#"use crate::ids::Id
use crate::branch::Branch

pub struct Registry {
    pub branches: Vec<Branch>,
}

impl Registry {
    pub fn find(self, id: Id) -> Branch? {
        for b in self.branches {
            if b.branch_id.value == id.value {
                return Some(b)
            }
        }
        None
    }
}
"#,
            ),
            (
                "resolver.wj",
                r#"use crate::branch::Branch
use crate::registry::Registry

fn hit(wal: Vec<u32>) -> u32? {
    if wal.len() > 0 {
        return Some(wal[0])
    }
    None
}

pub fn resolve(branch: Branch, registry: Registry) -> u32? {
    let own = hit(branch.wal)
    if own.is_some() {
        return own
    }
    match branch.parent {
        None => None,
        Some(parent) => {
            let pb = registry.find(parent.parent_id)
            match pb {
                None => None,
                Some(p) => resolve(p, registry),
            }
        }
    }
}
"#,
            ),
            (
                "main.wj",
                r#"use crate::ids::Id
use crate::parent::Parent
use crate::branch::Branch
use crate::registry::Registry
use crate::resolver::resolve

fn mk(id: u32, wal: Vec<u32>, parent: Parent?) -> Branch {
    Branch { branch_id: Id { value: id }, parent: parent, wal: wal }
}

fn main() {
    let root = mk(1, vec![7], None)
    let child = mk(2, Vec::new(), Some(Parent { parent_id: Id { value: 1 }, fork: 0 }))
    let reg = Registry { branches: vec![root] }
    println("${resolve(child, reg).unwrap_or(0)}")
}
"#,
            ),
        ],
    );
    let want = interpreted(tmp.path());
    assert_eq!(want.trim(), "7");
    assert_eq!(compiled(tmp.path(), &["ids", "parent", "branch", "registry", "resolver"]), want);
}
