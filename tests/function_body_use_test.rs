//! A `use` inside a function body counts for that function in `wj check` and in both engines, as it always did in the
//! compiled build, and what it imports is seen by the effect check like a `use` at the top of the file.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use windjammer::check::check_sources;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn codes(src: &str) -> Vec<String> {
    let found = check_sources(Path::new("."), &[("main.wj".to_string(), src.to_string())]);
    found
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code)
        .collect()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{:?}\n{}\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// `wj run` checks the program first, so both runs also say that `wj check` accepts it.
fn both_engines_print(files: &[(&str, &str)], expected: &str) {
    let tmp = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = tmp.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    for engine in ["--interpret", "--compiled"] {
        let o = run(tmp.path(), &["run", engine, "--no-lint", "src/main.wj"]);
        // a compiled run prints the build's progress lines first
        assert!(
            o.status.success() && String::from_utf8_lossy(&o.stdout).ends_with(expected),
            "{engine}: {}",
            text(&o)
        );
    }
}

#[test]
fn a_body_imports_from_a_module_of_the_program() {
    both_engines_print(
        &[
            ("src/main.wj", "mod geo\n\nfn main() {\n    use geo::Pt\n    use geo::far\n    use geo::near as n\n    let p: Pt = Pt { x: 1, y: 2 }\n    let f = far\n    println(\"${p.sum()} ${far(p)} ${f(p)} ${n(p)} ${geo::near(p)}\")\n}\n"),
            ("src/geo.wj", "pub struct Pt { x: int, y: int }\n\nimpl Pt {\n    pub fn sum(self) -> int { self.x + self.y }\n}\n\npub fn far(p: Pt) -> int { p.x * 10 }\n\npub fn near(p: Pt) -> int { p.y }\n"),
        ],
        "3 10 10 2 2\n",
    );
}

#[test]
fn a_body_imports_from_std() {
    both_engines_print(
        &[("src/main.wj", "fn root() -> f64 {\n    use std::math::sqrt\n    let f = sqrt\n    f(16.0)\n}\n\nfn all() -> i64 {\n    if true {\n        use std::math::*\n        return abs_i64(-3)\n    }\n    0\n}\n\nfn main() {\n    use std::math\n    println(\"${root()} ${all()} ${math::abs_i64(-5)}\")\n}\n")],
        "4 3 5\n",
    );
}

/// The import counts in the function that writes it and in no other.
#[test]
fn another_function_does_not_see_the_import() {
    let of = |main: &str| {
        format!("fn f() -> i64 {{\n    use one::Pair\n    use one::make\n    let p: Pair = Pair {{ a: 1 }}\n    let g = make\n    p.a\n}}\n\nfn main() {{\n    {main}\n}}\n")
    };
    assert_eq!(codes(&of("println(\"${f()}\")")), Vec::<String>::new());
    assert_eq!(codes(&of("let q = Pair { a: 2 }")), ["WJ0005"]);
    assert_eq!(codes(&of("let q: Pair = f()")), ["WJ0005"]);
    assert_eq!(codes(&of("let g = make")), ["WJ0001"]);
    assert_eq!(codes(&of("make(1)")), ["WJ0002"]);
}

/// A `use` counts in the block that writes it and in the blocks inside that one, not in a sibling block or after its
/// block ends. Must fail: taking every `use` of a body for the whole body accepts the uses after the `if`.
#[test]
fn a_sibling_block_does_not_see_the_import() {
    let of = |after: &str| {
        format!("fn f() -> i64 {{\n    if true {{\n        use one::Pair\n        use one::make\n        let p: Pair = Pair {{ a: 1 }}\n        if p.a > 0 {{\n            let g = make\n        }}\n        return p.a\n    }}\n    {after}\n    0\n}}\n\nfn main() {{\n    println(\"${{f()}}\")\n}}\n")
    };
    assert_eq!(codes(&of("")), Vec::<String>::new());
    assert_eq!(codes(&of("let q = Pair { a: 2 }")), ["WJ0005"]);
    assert_eq!(codes(&of("let g = make")), ["WJ0001"]);
    assert_eq!(codes(&of("make(1)")), ["WJ0002"]);
}

/// `@pure` is refused for a function that writes a file, wherever and under whatever name `write` is imported.
#[test]
fn an_effect_behind_an_import_is_seen() {
    let call = |import_above: &str, import_inside: &str, call: &str| {
        format!("{import_above}\n@pure\nfn save() {{\n    {import_inside}\n    {call}\n}}\n\nfn main() {{\n    save()\n}}\n")
    };
    for (above, inside, written) in [
        ("use std::fs::write", "", "write(\"a.txt\", \"x\")"),
        ("use std::fs::write as w", "", "w(\"a.txt\", \"x\")"),
        ("", "use std::fs::write", "write(\"a.txt\", \"x\")"),
        ("", "use std::fs::write as w", "w(\"a.txt\", \"x\")"),
        ("", "use std::fs", "fs.write(\"a.txt\", \"x\")"),
        ("", "use std::fs as f", "f::write(\"a.txt\", \"x\")"),
        ("", "use std::fs::*", "write(\"a.txt\", \"x\")"),
    ] {
        assert_eq!(
            codes(&call(above, inside, written)),
            ["WJ0042"],
            "`{above}` above, `{inside}` inside, `{written}`"
        );
    }
}

/// An import in a body is nearer than the program's own function of the name, counts for its whole block (also above the
/// line that writes it: the first line prints `far` of the `use` at the end) and ends with it. A private function of the module does not come through a glob.
#[test]
fn an_import_in_a_body_is_nearer_than_the_programs_own_function() {
    let geo = "pub fn pick(n: i64) -> i64 { n * 100 }\n\npub fn far(n: i64) -> i64 { n * 10 }\n\nfn low(n: i64) -> i64 { n * 1000 }\n\npub fn use_low() -> i64 { low(1) }\n";
    let main = "mod geo\n\nfn pick(n: i64) -> i64 { n }\n\nfn far(n: i64) -> i64 { n }\n\nfn low(n: i64) -> i64 { n }\n\nfn main() {\n    if true {\n        use geo::pick\n        println(\"${pick(1)} ${far(1)}\")\n    }\n    println(\"${pick(1)}\")\n    for i in 0..2 {\n        use geo::*\n        println(\"${pick(2)} ${far(2)} ${low(2)}\")\n    }\n    println(\"${pick(3)} ${far(3)}\")\n    use geo::far\n    println(\"${far(4)} ${pick(4)}\")\n}\n";
    both_engines_print(
        &[("src/main.wj", main), ("src/geo.wj", geo)],
        "100 10\n1\n200 20 2\n200 20 2\n3 30\n40 4\n",
    );
}

/// `use std::fs::*` in a body is nearer than the program's own function, so the call is std's in both engines and the
/// effect check has to read it that way too.
#[test]
fn a_glob_of_std_in_a_body_hides_the_programs_own_function_from_the_effect_check_too() {
    let program = |inside: &str| {
        format!("fn write(p: string, s: string) -> int {{ p.len() + s.len() }}\n\n@pure\nfn save() {{\n    {inside}\n    let _ = write(\"a.txt\", \"x\")\n}}\n\nfn main() {{\n    save()\n}}\n")
    };
    assert_eq!(codes(&program("use std::fs::*")), ["WJ0042"]);
    assert_eq!(
        codes(&program("use std::fs::*\n    let f = write")),
        ["WJ0042", "WJ0042"],
        "where it is named, and where it is called"
    );
    // std's `env` has no `write`, and the program's own function does nothing
    assert_eq!(codes(&program("use std::env::*")), Vec::<String>::new());
    assert_eq!(codes(&program("")), Vec::<String>::new());
}

/// A glob brings in what std declares and leaves the program's other functions alone; a named import of the same block is
/// nearer than a glob, whichever is written first.
#[test]
fn a_glob_of_std_in_a_body_gives_the_same_calls_in_both_engines() {
    let geo = "pub fn sqrt(x: float) -> float { x + 0.5 }\n";
    let main = "mod geo\n\nfn sqrt(x: float) -> float { x }\n\nfn half(x: float) -> float { x / 2.0 }\n\nfn main() {\n    println(\"${sqrt(16.0)}\")\n    if true {\n        use std::math::*\n        println(\"${sqrt(16.0)} ${half(3.0)}\")\n    }\n    if true {\n        use geo::sqrt\n        use std::math::*\n        println(\"${sqrt(16.0)}\")\n    }\n    if true {\n        use std::math::*\n        use geo::sqrt\n        println(\"${sqrt(16.0)}\")\n    }\n}\n";
    both_engines_print(
        &[("src/main.wj", main), ("src/geo.wj", geo)],
        "16\n4 1.5\n16.5\n16.5\n",
    );
}

/// The path of a body's `use geo::*` is not looked up through that glob itself: it was refused as an import chain without
/// an end. Two globs beside each other are no ring either, and std's own names stay judged beside a glob.
#[test]
fn a_glob_in_a_body_is_not_a_chain_of_itself() {
    let geo = "pub fn far(n: i64) -> i64 { n * 10 }\n";
    let low = "pub fn low(n: i64) -> i64 { n - 1 }\n";
    let main = "mod geo\nmod low\n\nenum Way { Up, Down }\n\nfn way(w: Way) -> int {\n    use Way::*\n    match w {\n        Up => 1,\n        Down => 2,\n    }\n}\n\nfn main() {\n    use geo::*\n    use low::*\n    use std::math::*\n    println(\"${far(1)} ${low(1)} ${sqrt(16.0)} ${low::low(2)} ${way(Way::Down)}\")\n}\n";
    both_engines_print(
        &[
            ("src/main.wj", main),
            ("src/geo.wj", geo),
            ("src/low.wj", low),
        ],
        "10 0 4 1 2\n",
    );
    let undeclared =
        "mod geo\n\nfn main() {\n    use geo::*\n    use std::fs\n    fs::no_such_name(\"a\")\n}\n";
    let found = check_sources(
        Path::new("."),
        &[
            ("main.wj".to_string(), undeclared.to_string()),
            ("geo.wj".to_string(), geo.to_string()),
        ],
    );
    assert!(
        found
            .iter()
            .any(|d| d.is_error() && d.message.contains("no_such_name")),
        "{found:?}"
    );
}
