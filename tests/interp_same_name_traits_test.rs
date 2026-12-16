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

/// Two modules declare `Port`; each program below implements one of them for a type in a third module, through
/// the module's own `use`. The trait is named by the import, not by its bare name.
const TWO_PORTS: &str = r#"mod a {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int { self.id() + 100 }
    }
}
mod b {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int { self.id() + 200 }
    }
}
"#;

fn run_main(body: &str) -> String {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}{body}"));
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    assert!(o.status.success(), "{s}");
    s
}

#[test]
fn an_impl_under_a_use_of_a_nested_trait_ignores_a_root_trait_of_that_name() {
    let s = run_main(
        r#"trait Port {
    fn id(self) -> int
    fn describe(self) -> int { self.id() + 900 }
}
mod z {
    use super::b::Port
    pub struct Z { pub n: int }
    impl Port for Z {
        fn id(self) -> int { self.n }
    }
}
use z::Z
fn main() {
    let z = Z { n: 1 }
    println("${z.describe()}")
}
"#,
    );
    assert!(s.contains("201"), "{s}");
}

#[test]
fn an_impl_under_a_plain_use_gets_that_traits_default_methods() {
    let s = run_main(
        r#"mod z {
    use super::a::Port
    pub struct Z { pub n: int }
    impl Port for Z {
        fn id(self) -> int { self.n }
    }
}
use z::Z
fn main() {
    let z = Z { n: 1 }
    println("${z.describe()}")
}
"#,
    );
    assert!(s.contains("101"), "{s}");
}

#[test]
fn an_impl_under_an_aliased_use_gets_that_traits_default_methods() {
    let s = run_main(
        r#"mod z {
    use super::a::Port as APort
    pub struct Z { pub n: int }
    impl APort for Z {
        fn id(self) -> int { self.n }
    }
}
use z::Z
fn main() {
    let z = Z { n: 1 }
    println("${z.describe()}")
}
"#,
    );
    assert!(s.contains("101"), "{s}");
}

#[test]
fn one_type_implementing_two_same_named_traits_dispatches_by_the_trait_written() {
    let s = run_main(
        r#"use a::Port as APort
use b::Port as BPort
struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
mod m2 {
    use super::T
    use super::b::Port
    impl Port for T {
        fn id(self) -> int { 2 }
    }
}
fn main() {
    let t = T { n: 0 }
    let x = APort::id(t)
    let y = BPort::id(t)
    println("${x} ${y}")
}
"#,
    );
    assert!(s.contains("1 2"), "{s}");
}

fn run_main_result(body: &str) -> (bool, String) {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}{body}"));
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    (o.status.success(), s)
}

#[test]
fn a_default_method_calls_its_own_traits_method_when_a_type_implements_two_same_named_traits() {
    let s = run_main(
        r#"use a::Port as APort
use b::Port as BPort
struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
mod m2 {
    use super::T
    use super::b::Port
    impl Port for T {
        fn id(self) -> int { 2 }
    }
}
fn main() {
    let t = T { n: 0 }
    println("${APort::describe(t)} ${BPort::describe(t)}")
}
"#,
    );
    assert!(s.contains("101 202"), "{s}");
}

#[test]
fn a_trait_path_call_on_a_type_that_does_not_implement_the_trait_is_an_error() {
    let (ok, s) = run_main_result(
        r#"use a::Port as APort
use b::Port as BPort
struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
fn main() {
    let t = T { n: 0 }
    println("${BPort::id(t)}")
}
"#,
    );
    assert!(!ok && (s.contains("E0277") || s.contains("WJ0017")) && s.contains("Port") && s.contains("T"), "{s}");
}

#[test]
fn a_trait_path_call_does_not_fall_back_to_an_inherent_method_of_the_same_name() {
    let (ok, s) = run_main_result(
        r#"use a::Port as APort
use b::Port as BPort
struct T { n: int }
impl T {
    fn id(self) -> int { 7 }
}
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
fn main() {
    let t = T { n: 0 }
    println("${BPort::id(t)}")
}
"#,
    );
    assert!(!ok && (s.contains("E0277") || s.contains("WJ0017")), "{s}");
}

const AMBIGUOUS: &str = r#"use a::Port as APort
use b::Port as BPort
struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
mod m2 {
    use super::T
    use super::b::Port
    impl Port for T {
        fn id(self) -> int { 2 }
    }
}
"#;

#[test]
fn a_method_two_traits_in_scope_provide_is_ambiguous_in_the_interpreter() {
    let (ok, s) = run_main_result(&format!("{AMBIGUOUS}fn main() {{\n    let t = T {{ n: 0 }}\n    println(\"${{t.id()}}\")\n}}\n"));
    assert!(!ok && s.contains("E0034"), "{s}");
}

#[test]
fn a_method_only_one_trait_in_scope_provides_is_not_ambiguous() {
    let s = run_main(
        r#"struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
mod m2 {
    use super::T
    use super::b::Port
    impl Port for T {
        fn id(self) -> int { 2 }
    }
}
use a::Port
fn main() {
    let t = T { n: 0 }
    println("${t.id()}")
}
"#,
    );
    assert!(s.contains('1'), "{s}");
}

#[test]
fn a_trait_the_module_never_imported_is_not_a_trait_name_there() {
    // two traits are named `Port`; main imports neither, so `Port` there is no trait (no display-name guess)
    let (ok, s) = run_main_result(
        r#"struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
fn main() {
    let t = T { n: 0 }
    println("${Port::id(t)}")
}
"#,
    );
    assert!(!ok, "{s}");
}

#[test]
fn wj_check_reports_an_ambiguous_method_call() {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}{AMBIGUOUS}fn main() {{\n    let t = T {{ n: 0 }}\n    println(\"${{t.id()}}\")\n}}\n"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!o.status.success() && s.contains("E0034"), "{s}");
}

#[test]
fn wj_check_accepts_a_method_call_one_trait_in_scope_provides() {
    let d = TempDir::new().unwrap();
    let body = format!(
        "{TWO_PORTS}struct T {{ n: int }}\nmod m1 {{\n    use super::T\n    use super::a::Port\n    impl Port for T {{\n        fn id(self) -> int {{ 1 }}\n    }}\n}}\nmod m2 {{\n    use super::T\n    use super::b::Port\n    impl Port for T {{\n        fn id(self) -> int {{ 2 }}\n    }}\n}}\nuse a::Port\nfn main() {{\n    let t = T {{ n: 0 }}\n    println(\"${{t.id()}}\")\n}}\n"
    );
    write(d.path(), "main.wj", &body);
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(o.status.success(), "{s}");
}

#[test]
fn a_closure_in_a_default_method_calls_its_own_traits_method() {
    let d = TempDir::new().unwrap();
    write(
        d.path(),
        "main.wj",
        r#"mod a {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int {
            let f = || self.id() + 100
            f()
        }
    }
}
mod b {
    pub trait Port {
        fn id(self) -> int
        fn describe(self) -> int {
            let f = || self.id() + 200
            f()
        }
    }
}
use a::Port as APort
use b::Port as BPort
struct T { n: int }
mod m1 {
    use super::T
    use super::a::Port
    impl Port for T {
        fn id(self) -> int { 1 }
    }
}
mod m2 {
    use super::T
    use super::b::Port
    impl Port for T {
        fn id(self) -> int { 2 }
    }
}
fn main() {
    let t = T { n: 0 }
    println("${APort::describe(t)} ${BPort::describe(t)}")
}
"#,
    );
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    assert!(o.status.success(), "{s}");
    assert!(s.contains("101 202"), "{s}");
}
