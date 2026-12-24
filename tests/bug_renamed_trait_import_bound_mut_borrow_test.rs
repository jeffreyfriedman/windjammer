#![cfg(not(any(
    feature = "parser_tests",
    feature = "analyzer_tests",
    feature = "codegen_tests",
    feature = "interpreter_tests",
    feature = "conformance_tests",
    feature = "integration_tests",
)))]

//! A trait bound written with a renamed import (`use crate::net::Bump as NetPort`, then `P: NetPort`,
//! `where Q: NetPort` or `impl NetPort`) names the imported trait. A parameter whose bound method writes its
//! receiver is a mutable borrow at the call site, exactly as with the trait's own name: the compiled program
//! prints what the interpreter prints. A parameter changed through such a bound is declared `edit` (WJ0218), and an
//! unmarked one is refused whichever way the bound is written.

use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const NET: &str = r#"
pub trait Bump {
    fn bump(&mut self, n: int)
}

pub struct Port {
    pub count: int,
}

impl Bump for Port {
    fn bump(self, n: int) {
        self.count += n
    }
}
"#;

const CONN: &str = r#"
use crate::net::Bump as NetPort

pub fn connect<P: NetPort>(edit p: P) {
    p.bump(10)
    p.bump(10)
}

pub fn link<Q>(edit q: Q) where Q: NetPort {
    q.bump(1)
}

pub fn plug(edit r: impl NetPort) {
    r.bump(100)
}
"#;

const MAIN: &str = r#"
mod net
mod conn

fn main() {
    let mut port = net::Port { count: 0 }
    conn::connect(edit port)
    let a = port.count
    conn::link(edit port)
    let b = port.count
    conn::plug(edit port)
    println("${a} ${b} ${port.count}")
}
"#;

const SINGLE_FILE: &str = r#"
mod net {
    pub trait Bump {
        fn bump(&mut self, n: int)
    }
    pub struct Port {
        pub count: int,
    }
    impl Bump for Port {
        fn bump(self, n: int) {
            self.count += n
        }
    }
}

use net::Bump as NetPort

fn connect<P: NetPort>(edit p: P) {
    p.bump(10)
    p.bump(10)
}

fn main() {
    let mut port = net::Port { count: 0 }
    connect(edit port)
    println("${port.count}")
}
"#;

fn wj() -> &'static str {
    env!("CARGO_BIN_EXE_wj")
}

fn interpreted(main_wj: &Path) -> String {
    let run = Command::new(wj())
        .arg("run")
        .arg(main_wj)
        .output()
        .expect("wj run");
    assert!(
        run.status.success(),
        "wj run failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    String::from_utf8_lossy(&run.stdout).trim().to_string()
}

/// Builds `input` with `wj build --no-cargo`, compiles the emitted `main.rs` with rustc and runs it.
fn compiled(input: &Path, tmp: &Path) -> String {
    let out = tmp.join("out");
    let build = Command::new(wj())
        .args([
            "build",
            input.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
            "--no-cargo",
        ])
        .output()
        .expect("wj build");
    assert!(
        build.status.success(),
        "wj build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = tmp.join("prog");
    let rustc = Command::new("rustc")
        .args(["--edition", "2021", "-A", "warnings", "-o"])
        .arg(&exe)
        .arg(out.join("main.rs"))
        .output()
        .expect("rustc");
    let emitted: String = std::fs::read_dir(&out)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "rs"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rustc.status.success(),
        "rustc rejected the emitted crate:\n{}\n--- emitted ---\n{emitted}",
        String::from_utf8_lossy(&rustc.stderr)
    );
    let run = Command::new(&exe).output().expect("run compiled program");
    assert!(run.status.success(), "compiled program failed");
    String::from_utf8_lossy(&run.stdout).trim().to_string()
}

#[test]
fn renamed_trait_bound_across_files_borrows_mutably() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("net.wj"), NET).unwrap();
    std::fs::write(src.join("conn.wj"), CONN).unwrap();
    std::fs::write(src.join("main.wj"), MAIN).unwrap();

    assert_eq!(interpreted(&src.join("main.wj")), "20 21 121");
    assert_eq!(compiled(&src, tmp.path()), "20 21 121");
}

#[test]
fn renamed_trait_bound_in_one_file_borrows_mutably() {
    let tmp = TempDir::new().expect("tempdir");
    let main_wj = tmp.path().join("main.wj");
    std::fs::write(&main_wj, SINGLE_FILE).unwrap();

    assert_eq!(interpreted(&main_wj), "20");
    assert_eq!(compiled(&main_wj, tmp.path()), "20");
}

/// `wj check` on `main_wj`: its exit status and its output.
fn check(main_wj: &Path) -> (bool, String) {
    let o = Command::new(wj())
        .arg("check")
        .arg(main_wj)
        .output()
        .expect("wj check");
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

/// Must fail without the bound resolution: a parameter changed through a method of a trait bound written with a
/// renamed import (`P: NetPort`, `where Q: NetPort`, `impl NetPort`) is a change of the caller's value, so a
/// parameter without `edit` is refused (WJ0218), as it is under the trait's own name. Without it the change was
/// silently lost in both engines (the programs printed 0).
#[test]
fn an_unmarked_parameter_changed_through_a_renamed_bound_is_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("net.wj"), NET).unwrap();
    std::fs::write(src.join("conn.wj"), CONN.replace("edit ", "")).unwrap();
    std::fs::write(src.join("main.wj"), MAIN.replace("edit ", "")).unwrap();
    let (ok, out) = check(&src.join("main.wj"));
    assert!(!ok, "{out}");
    for p in ["p", "q", "r"] {
        assert!(
            out.contains(&format!(
                "error[WJ0218]: parameter `{p}` is changed but is not declared `edit`"
            )),
            "`{p}`:\n{out}"
        );
    }

    let single = tmp.path().join("single.wj");
    std::fs::write(&single, SINGLE_FILE.replace("edit ", "")).unwrap();
    let (ok, out) = check(&single);
    assert!(
        !ok && out.contains("error[WJ0218]: parameter `p` is changed but is not declared `edit`"),
        "{out}"
    );
}

/// The bound is read in a nested module from that module's own `use`, not the file's.
#[test]
fn a_renamed_bound_in_a_nested_module_reads_that_modules_import() {
    let tmp = TempDir::new().expect("tempdir");
    let main_wj = tmp.path().join("main.wj");
    let nested = SINGLE_FILE.replace("edit ", "").replace(
        "use net::Bump as NetPort\n\nfn connect<P: NetPort>(p: P) {\n    p.bump(10)\n    p.bump(10)\n}\n",
        "mod wire {\n    use super::net::Bump as NetPort\n\n    pub fn connect<P: NetPort>(p: P) {\n        p.bump(10)\n    }\n}\n",
    ).replace("    connect(port)\n", "    wire::connect(port)\n");
    assert!(nested.contains("mod wire"), "{nested}");
    std::fs::write(&main_wj, nested).unwrap();
    let (ok, out) = check(&main_wj);
    assert!(
        !ok && out.contains("error[WJ0218]: parameter `p` is changed but is not declared `edit`"),
        "{out}"
    );
}
