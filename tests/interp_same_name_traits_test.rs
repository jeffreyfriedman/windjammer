#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! Two traits of one name in two modules (`audio::Port`, `ports::Port`) are two traits under the interpreter:
//! each module's implementors get their own default methods.


use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(dir: &Path, name: &str, content: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn run(d: &Path, args: &[&str]) -> (Output, String) {
    let o = Command::new(WJ).args(args).current_dir(d).output().unwrap();
    let s = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    (o, s)
}

const PROGRAM: &str = r#"mod audio {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int { self.id() + 100 }
    }
    pub struct A { pub n: int }
    impl Port for A {
        fn id(self) -> int { self.n }
    }
}
mod ports {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int { self.id() + 200 }
    }
    pub struct B { pub n: int }
    impl Port for B {
        fn id(self) -> int { self.n }
    }
}
use audio::A
use ports::B
fn main() {
    let a = A { n: 1 }
    let b = B { n: 2 }
    println("${a.describe()} ${b.describe()}")
}
"#;

#[test]
fn same_name_traits_in_two_modules_keep_their_own_defaults() {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", PROGRAM);
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    assert!(o.status.success(), "{s}");
    assert!(s.contains("101 202"), "{s}");
}

#[test]
fn same_name_traits_in_a_project_do_not_stop_tests() {
    let d = TempDir::new().unwrap();
    write(d.path(), "wj.toml", "[package]\nname = \"r\"\nversion = \"0.1.0\"\n");
    let body = PROGRAM.replace("fn main() {", "@test\nfn test_defaults() {").replace("    println(\"${a.describe()} ${b.describe()}\")", "    assert_eq(a.describe(), 101)\n    assert_eq(b.describe(), 202)");
    write(d.path(), "src/lib_test.wj", &body);
    let (o, s) = run(d.path(), &["test", "--interpret"]);
    assert!(o.status.success(), "{s}");
    assert!(s.contains("1 passed; 0 failed"), "{s}");
}
