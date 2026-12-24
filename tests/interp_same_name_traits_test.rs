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

const IMPLS_FOR_T: &str = r#"struct T { n: int }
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
    println("${t.id()}")
}
"#;

#[test]
fn wj_check_reports_an_ambiguous_method_call_when_both_traits_come_in_by_glob() {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}use a::*\nuse b::*\n{IMPLS_FOR_T}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!o.status.success() && s.contains("E0034"), "{s}");
}

#[test]
fn wj_check_reports_an_ambiguous_method_call_when_one_trait_is_named_and_one_comes_in_by_glob() {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}use a::Port as APort\nuse b::*\n{IMPLS_FOR_T}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!o.status.success() && s.contains("E0034"), "{s}");
}

#[test]
fn wj_check_accepts_a_method_call_when_only_one_trait_comes_in_by_glob() {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &format!("{TWO_PORTS}use a::*\n{IMPLS_FOR_T}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!s.contains("E0034"), "{s}");
    assert!(o.status.success(), "{s}");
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

/// Every way of writing the receiver of `x.id()`, each with a type the declarations fix to `T`. With both `Port`s in
/// scope each call is E0034 (WJ0214) whatever the receiver's shape; with one in scope it is that trait's `id`.
const RECEIVER_SHAPES: &[(&str, &str)] = &[
    ("a local bound to a struct literal", "    let t = T { n: 0 }\n    println(\"${t.id()}\")\n"),
    ("a local bound to a function's result", "    let t = make()\n    println(\"${t.id()}\")\n"),
    ("a struct literal", "    println(\"${T { n: 0 }.id()}\")\n"),
    ("a function's result", "    println(\"${make().id()}\")\n"),
    ("an associated function's result", "    println(\"${T::new().id()}\")\n"),
    ("a method's result", "    println(\"${make().me().id()}\")\n"),
    ("a field", "    let w = W { t: make() }\n    println(\"${w.t.id()}\")\n"),
    ("a field of a field", "    let o = Outer { w: W { t: make() } }\n    println(\"${o.w.t.id()}\")\n"),
    ("a for-loop binding over a list literal", "    for t in [make(), make()] {\n        println(\"${t.id()}\")\n    }\n"),
    ("a for-loop binding over a typed parameter", "    each([make()])\n"),
    ("an element of a list", "    let v = [make()]\n    println(\"${v[0].id()}\")\n"),
    ("the `?` of an option", "    println(\"${tried()}\")\n"),
    ("a match binding of an option", "    match maybe() {\n        Some(t) => println(\"${t.id()}\"),\n        None => {}\n    }\n"),
    ("self in an inherent method", "    println(\"${make().via_self()}\")\n"),
];

/// Helpers that themselves call `id`, each in the program only when the shape's `main` uses it, so that the one `id` call
/// of a program is the shape's own.
const SHAPE_HELPERS: &[(&str, &str)] = &[
    ("via_self", "impl T {\n    fn via_self(self) -> int { self.id() }\n}\n"),
    ("tried()", "fn tried_id() -> Option<int> { Some((maybe()?).id()) }\nfn tried() -> int {\n    match tried_id() {\n        Some(n) => n,\n        None => 0,\n    }\n}\n"),
    ("each(", "fn each(v: Vec<T>) {\n    for t in v {\n        println(\"${t.id()}\")\n    }\n}\n"),
];

/// The program around one shape: the two impls of `T`, helpers that give a `T`, and `main` with the shape; only the
/// shape calls `id`.
fn shape_program(uses: &str, main: &str) -> String {
    let helpers: String = SHAPE_HELPERS.iter().filter(|(name, _)| main.contains(name)).map(|(_, code)| *code).collect();
    format!(
        r#"{TWO_PORTS}{uses}struct T {{ n: int }}
struct W {{ t: T }}
struct Outer {{ w: W }}
mod m1 {{
    use super::T
    use super::a::Port
    impl Port for T {{
        fn id(self) -> int {{ 1 }}
    }}
}}
mod m2 {{
    use super::T
    use super::b::Port
    impl Port for T {{
        fn id(self) -> int {{ 2 }}
    }}
}}
impl T {{
    fn new() -> T {{ T {{ n: 0 }} }}
    fn me(self) -> T {{ self }}
}}
fn make() -> T {{ T {{ n: 0 }} }}
fn maybe() -> Option<T> {{ Some(make()) }}
{helpers}fn main() {{
{main}}}
"#
    )
}

#[test]
fn wj_check_reports_an_ambiguous_method_call_whatever_the_receivers_shape() {
    let mut missed = Vec::new();
    for (shape, main) in RECEIVER_SHAPES {
        let d = TempDir::new().unwrap();
        write(d.path(), "main.wj", &shape_program("use a::Port as APort\nuse b::Port as BPort\n", main));
        let (o, s) = run(d.path(), &["check", "main.wj"]);
        if o.status.success() || !s.contains("WJ0214") {
            missed.push(format!("{shape}:\n{s}"));
        }
    }
    assert!(missed.is_empty(), "WJ0214 missed {} receiver shape(s):\n{}", missed.len(), missed.join("\n"));
}

#[test]
fn the_interpreter_refuses_an_ambiguous_method_call_whatever_the_receivers_shape() {
    let mut ran = Vec::new();
    for (shape, main) in RECEIVER_SHAPES {
        let d = TempDir::new().unwrap();
        write(d.path(), "main.wj", &shape_program("use a::Port as APort\nuse b::Port as BPort\n", main));
        let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
        if o.status.success() || !s.contains("E0034") {
            ran.push(format!("{shape}:\n{s}"));
        }
    }
    assert!(ran.is_empty(), "the interpreter ran {} ambiguous call(s):\n{}", ran.len(), ran.join("\n"));
}

#[test]
fn every_receiver_shape_is_accepted_with_one_trait_in_scope() {
    for (shape, main) in RECEIVER_SHAPES {
        for one in ["use a::Port\n", "use b::Port\n"] {
            let d = TempDir::new().unwrap();
            write(d.path(), "main.wj", &shape_program(one, main));
            let (o, s) = run(d.path(), &["check", "main.wj"]);
            assert!(o.status.success(), "{shape} ({one}): {s}");
        }
        let d = TempDir::new().unwrap();
        write(d.path(), "main.wj", &shape_program("use a::Port\n", main));
        let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
        assert!(o.status.success() && s.contains('1') && !s.contains('2'), "{shape}: {s}");
    }
}

/// `B: A`, and `T` implements `A` and an unrelated `C` that also declares `m`. Inside `B`'s default method `self.m()` is
/// `A::m` (`Self: B` implies `Self: A`; `C` is no bound), however the impls are ordered.
fn supertrait_program(impls: &str, supers: &str) -> String {
    format!(
        "trait A {{\n    fn m(&self) -> int\n}}\ntrait C {{\n    fn m(&self) -> int\n}}\ntrait X: A {{}}\ntrait B: {supers} {{\n    fn g(&self) -> int {{ self.m() }}\n}}\nstruct T {{ n: int }}\n{impls}impl X for T {{}}\nimpl B for T {{}}\nfn main() {{\n    println(\"${{B::g(T {{ n: 0 }})}}\")\n}}\n"
    )
}

const IMPL_A: &str = "impl A for T {\n    fn m(self) -> int { 10 }\n}\n";
const IMPL_C: &str = "impl C for T {\n    fn m(self) -> int { 30 }\n}\n";

fn run_program(src: &str) -> (bool, String) {
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", src);
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    (o.status.success(), s)
}

#[test]
fn a_default_method_calls_its_supertraits_method_with_the_unrelated_traits_impl_first() {
    let (ok, s) = run_program(&supertrait_program(&format!("{IMPL_C}{IMPL_A}"), "A"));
    assert!(ok && s.contains("10") && !s.contains("30"), "{s}");
}

#[test]
fn a_default_method_calls_its_supertraits_method_with_the_supertraits_impl_first() {
    let (ok, s) = run_program(&supertrait_program(&format!("{IMPL_A}{IMPL_C}"), "A"));
    assert!(ok && s.contains("10") && !s.contains("30"), "{s}");
}

#[test]
fn a_default_method_calls_a_transitive_supertraits_method() {
    // B: X, X: A: `A::m` two levels up, `C`'s impl registered first
    let (ok, s) = run_program(&supertrait_program(&format!("{IMPL_C}{IMPL_A}"), "X"));
    assert!(ok && s.contains("10") && !s.contains("30"), "{s}");
}

#[test]
fn a_method_two_supertraits_declare_is_ambiguous_in_a_default_method() {
    // B: A + C: both are bounds, so `self.m()` names neither (E0034), in either impl order
    for impls in [format!("{IMPL_C}{IMPL_A}"), format!("{IMPL_A}{IMPL_C}")] {
        let (ok, s) = run_program(&supertrait_program(&impls, "A + C"));
        assert!(!ok && s.contains("E0034"), "{s}");
    }
}

/// Receivers whose type no declaration fixes (a generic function's result, a closure's, a tuple binding): `wj check`
/// cannot know them, so the interpreter decides E0034 on the value's type when the call runs.
const RUNTIME_SHAPES: &[(&str, &str)] = &[
    ("a generic function's result", "    println(\"${same(make()).id()}\")\n"),
    ("a closure's result", "    let f = || make()\n    println(\"${f().id()}\")\n"),
    ("a tuple binding", "    let (t, u) = (make(), make())\n    println(\"${t.id()}\")\n"),
];

#[test]
fn the_interpreter_refuses_an_ambiguous_call_on_a_receiver_only_the_running_program_types() {
    for (shape, main) in RUNTIME_SHAPES {
        let d = TempDir::new().unwrap();
        let src = shape_program("use a::Port as APort\nuse b::Port as BPort\n", main).replace("fn make()", "fn same<X>(x: X) -> X { x }\nfn make()");
        write(d.path(), "main.wj", &src);
        let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
        assert!(!o.status.success() && s.contains("E0034") && s.contains("a::Port") && s.contains("b::Port"), "{shape}: {s}");
    }
}

#[test]
fn a_receiver_only_the_running_program_types_runs_the_one_trait_in_scope() {
    for (shape, main) in RUNTIME_SHAPES {
        let d = TempDir::new().unwrap();
        let src = shape_program("use a::Port\n", main).replace("fn make()", "fn same<X>(x: X) -> X { x }\nfn make()");
        write(d.path(), "main.wj", &src);
        let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
        assert!(o.status.success() && s.contains('1'), "{shape}: {s}");
    }
}

#[test]
fn an_inherent_method_answers_a_receiver_only_the_running_program_types() {
    // `T` has its own `id`: the call is the inherent one even with both traits in scope (no E0034)
    let main = "    println(\"${same(make()).id()}\")\n";
    let src = shape_program("use a::Port as APort\nuse b::Port as BPort\n", main)
        .replace("fn make()", "fn same<X>(x: X) -> X { x }\nfn make()")
        .replace("    fn new() -> T", "    fn id(self) -> int { 7 }\n    fn new() -> T")
        .replace("    fn via_self(self) -> int { self.id() }\n", "");
    let d = TempDir::new().unwrap();
    write(d.path(), "main.wj", &src);
    let (o, s) = run(d.path(), &["run", "--interpret", "main.wj"]);
    assert!(o.status.success() && s.contains('7'), "{s}");
}

const T_ONLY: &str = r#"struct T { n: int }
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
fn wj_check_reports_an_ambiguous_method_call_when_both_traits_come_in_by_globs_in_the_body() {
    let d = TempDir::new().unwrap();
    let main = "fn main() {\n    use a::*\n    use b::*\n    let t = T { n: 0 }\n    println(\"${t.id()}\")\n}\n";
    write(d.path(), "main.wj", &format!("{TWO_PORTS}{T_ONLY}{main}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!o.status.success() && s.contains("E0034"), "{s}");
}

#[test]
fn wj_check_reports_an_ambiguous_method_call_when_one_trait_is_named_and_one_comes_in_by_a_glob_in_the_body() {
    let d = TempDir::new().unwrap();
    let main = "fn main() {\n    use b::*\n    let t = T { n: 0 }\n    println(\"${t.id()}\")\n}\n";
    write(d.path(), "main.wj", &format!("{TWO_PORTS}use a::Port as APort\n{T_ONLY}{main}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!o.status.success() && s.contains("E0034"), "{s}");
}

#[test]
fn wj_check_does_not_let_a_body_glob_bring_traits_into_scope_in_another_function() {
    let d = TempDir::new().unwrap();
    let main = "fn other() {\n    use a::*\n    use b::*\n}\nfn main() {\n    let t = T { n: 0 }\n    println(\"${t.id()}\")\n}\n";
    write(d.path(), "main.wj", &format!("{TWO_PORTS}{T_ONLY}{main}"));
    let (o, s) = run(d.path(), &["check", "main.wj"]);
    assert!(!s.contains("E0034"), "{s}");
    let _ = o;
}
