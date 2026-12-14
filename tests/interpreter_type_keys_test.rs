//! Types of one name declared in several modules (`src/interpreter/type_keys.rs`): every written name picks the declaration
//! its module sees, and the interpreter works each name out a bounded number of times, however often a site runs.

use windjammer::interpreter::Interpreter;

const FILES: &[(&str, &str)] = &[
    (
        "main.wj",
        "use a\nuse b\nuse reexport\nuse alias\nuse body\n\nfn run(n: int) -> string {\n    let mut out = \"\"\n    for i in 0..n {\n        out = \"${a::make(i).tag()} ${b::make(i).tag()} ${reexport::make(i).tag()} ${alias::make(i).tag()} ${body::from_a(i)} ${body::from_b(i)} ${a::pick(i)} ${b::pick(i)} ${a::boxed(i)} ${b::boxed(i)} ${a::decode()} ${b::decode()}\"\n    }\n    out\n}\n\nfn few() {\n    println(run(10))\n}\n\nfn many() {\n    println(run(500))\n}\n\nfn main() {\n    println(run(10))\n}\n",
    ),
    (
        "a.wj",
        "use std::json\n\npub struct P {\n    pub x: int,\n}\n\nimpl P {\n    pub fn tag(self) -> string {\n        \"a${self.x}\"\n    }\n}\n\npub enum E {\n    On { n: int },\n    Off,\n}\n\npub struct Cell<T> {\n    pub left: T,\n}\n\npub fn make(n: int) -> P {\n    P { x: n }\n}\n\npub fn pick(n: int) -> int {\n    let e = E::On { n: n }\n    match e {\n        E::On { n } => n + 1,\n        E::Off => 0,\n    }\n}\n\npub fn boxed(n: int) -> int {\n    let c = Cell { left: P { x: n } }\n    c.left.x\n}\n\npub fn decode() -> int {\n    let r: Result<P, string> = json.parse_string(\"{\\\"x\\\":4}\")\n    match r {\n        Ok(p) => p.x,\n        Err(_) => -1,\n    }\n}\n",
    ),
    (
        "b.wj",
        "use std::json\n\npub struct P {\n    pub y: string,\n}\n\nimpl P {\n    pub fn tag(self) -> string {\n        \"b${self.y}\"\n    }\n}\n\npub enum E {\n    Off,\n    On { s: string },\n}\n\npub struct Cell<T> {\n    pub right: T,\n}\n\npub fn make(n: int) -> P {\n    P { y: \"${n}\" }\n}\n\npub fn pick(n: int) -> string {\n    let e = E::On { s: \"s${n}\" }\n    match e {\n        E::On { s } => s,\n        E::Off => \"off\",\n    }\n}\n\npub fn boxed(n: int) -> string {\n    let c = Cell { right: P { y: \"r${n}\" } }\n    c.right.y\n}\n\npub fn decode() -> string {\n    let r: Result<P, string> = json.parse_string(\"{\\\"y\\\":\\\"j\\\"}\")\n    match r {\n        Ok(p) => p.y,\n        Err(_) => \"err\",\n    }\n}\n",
    ),
    ("reexport.wj", "pub use crate::b::P\n\npub fn make(n: int) -> P {\n    P { y: \"re${n}\" }\n}\n"),
    ("alias.wj", "use crate::a::P as Q\n\npub fn make(n: int) -> Q {\n    Q { x: n + 100 }\n}\n"),
    (
        "body.wj",
        "pub fn from_a(n: int) -> int {\n    use crate::a::P as Local\n    let p = Local { x: n }\n    p.x\n}\n\npub fn from_b(n: int) -> string {\n    use crate::b::P as Local\n    let p = Local { y: \"l${n}\" }\n    p.y\n}\n",
    ),
];

fn want(i: usize) -> String {
    format!("a{i} b{i} bre{i} a{} {i} l{i} {} s{i} {i} r{i} 4 j\n", i + 100, i + 1)
}

fn loaded(resolved: bool) -> (tempfile::TempDir, Interpreter) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wj.toml"), "[package]\nname = \"keys\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    for (name, text) in FILES {
        std::fs::write(dir.path().join("src").join(name), text).unwrap();
    }
    let mut it = Interpreter::new_capturing();
    it.set_engine_resolved(resolved);
    it.load_program_at(&dir.path().join("src/main.wj")).expect("load");
    (dir, it)
}

fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap().join().unwrap();
}

fn eval(it: &mut Interpreter, src: &str) -> String {
    it.repl_eval(src).unwrap_or_else(|e| panic!("{src}: {e:?}")).unwrap_or_default()
}

/// Two modules' `P`, `E` and generic `Cell`, a re-export, an alias and function-body imports, in both engines.
#[test]
fn every_module_gets_its_own_type_of_a_shared_name() {
    big_stack(|| {
        for resolved in [false, true] {
            let (_dir, mut it) = loaded(resolved);
            eval(&mut it, "few()");
            assert_eq!(it.get_output(), want(9), "resolved={resolved}");
        }
    });
}

/// Fifty times the iterations work out no key more: the count follows the sites of the program, not their executions.
#[test]
fn a_site_works_its_key_out_a_bounded_number_of_times() {
    big_stack(|| {
        for resolved in [false, true] {
            let (_dir, mut it) = loaded(resolved);
            eval(&mut it, "few()");
            let warm = it.type_key_builds();
            assert!(warm > 0, "the program has duplicate types, so some keys are worked out");
            eval(&mut it, "many()");
            let more = it.type_key_builds() - warm;
            assert_eq!(it.get_output(), want(9) + &want(499));
            // the new name `many`, looked up in the root module
            assert!(more <= 4, "{more} keys worked out again (resolved={resolved}, {warm} before)");
        }
    });
}

/// What a name denotes can change while the program is loaded (a session rebinds an import, or declares a type): the next
/// use sees the new meaning, in the same module and for the same text.
#[test]
fn a_rebound_or_redefined_name_is_worked_out_again() {
    big_stack(|| {
        for resolved in [false, true] {
            let (_dir, mut it) = loaded(resolved);
            eval(&mut it, "use a::P as Z");
            assert_eq!(eval(&mut it, "Z { x: 1 }.x"), "1");
            eval(&mut it, "use b::P as Z");
            assert_eq!(eval(&mut it, "Z { y: \"now b\" }.y"), "\"now b\"");
            eval(&mut it, "use a::P as Z");
            assert_eq!(eval(&mut it, "Z { x: 3 }.x"), "3");
            eval(&mut it, "struct Fresh { one: int }");
            assert_eq!(eval(&mut it, "Fresh { one: 1 }.one"), "1");
            eval(&mut it, "struct Fresh { two: int }");
            assert_eq!(eval(&mut it, "Fresh { two: 2 }.two"), "2");
            eval(&mut it, "struct P { z: int }");
            assert_eq!(eval(&mut it, "P { z: 5 }.z"), "5");
            assert_eq!(eval(&mut it, "a::make(6).tag()"), "\"a6\"");
            assert_eq!(eval(&mut it, "b::make(7).tag()"), "\"b7\"");
        }
    });
}

/// No duplicate names: every key is the written text, and none is worked out.
#[test]
fn a_program_with_no_shared_name_works_nothing_out() {
    big_stack(|| {
        let mut it = Interpreter::new_capturing();
        eval(&mut it, "struct P { x: int }");
        assert_eq!(eval(&mut it, "P { x: 1 }.x"), "1");
        assert_eq!(it.type_key_builds(), 0);
    });
}
