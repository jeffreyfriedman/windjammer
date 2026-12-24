//! Two imports a compiled program may use, and the interpreter runs: the variants of an enum of another module
//! (`use shapes::Round::*`), and a std module that a module of the program re-exports (`pub use std::fs`).

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// The output of the compiled program of these files.
fn compiled(files: &[(&str, &str)]) -> String {
    let d = TempDir::new().expect("tempdir");
    for (name, text) in files {
        std::fs::write(d.path().join(name), text).expect("write");
    }
    let o = Command::new(WJ).args(["run", "--compiled", "--no-lint", "main.wj"]).current_dir(d.path()).output().expect("wj");
    assert!(o.status.success(), "{:?}: {}{}", files[0], String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

// Must-fail: let `qualify_enum_variant_path` return `path` always and `Round` is not found; let `glob_variant_payload`
// return `None` and `Circle(2)` holds an `i32`.
#[test]
fn a_glob_of_an_enum_in_another_module_names_its_variants() {
    let shapes = "pub enum Round { Circle(int), Ring { inner: int, outer: int }, Dot }\n\npub fn area(r: Round) -> int {\n    match r { Round::Circle(n) => n, Round::Ring { inner, outer } => outer - inner, Round::Dot => 0 }\n}\n";
    let body = r#"
fn main() {
    let r = Circle(2)
    println("${match r { Circle(n) => n, Ring { inner, outer } => outer - inner, Dot => 0 }}")
    let d = Dot
    if let Circle(k) = d { println("${k}") } else { println("none") }
    for r in [Circle(3), Dot, Ring { inner: 1, outer: 5 }] { println("${shapes::area(r)}") }
}
"#;
    let own_glob = format!("{shapes}\npub use self::Round::*\n");
    let forms = [
        ("use shapes::Round::*", shapes),
        ("use crate::shapes::Round::*", shapes),
        ("use shapes::Round\nuse shapes::Round::*", shapes),
        ("use shapes::Round as R\nuse shapes::Round::*", shapes),
        ("use shapes::*", own_glob.as_str()),
    ];
    for (uses, shapes) in forms {
        let main = format!("mod shapes\n{uses}\n{body}");
        assert_eq!(compiled(&[("main.wj", &main), ("shapes.wj", shapes)]), "2\nnone\n3\n0\n4\n", "{uses}");
    }
}

// Must-fail: drop the `pub ` in `generate_use` and `fs` is not found in `main.wj`.
#[test]
fn a_module_re_exports_a_std_module() {
    let cases = [
        ("pub use std::fs", "use c::*", "fs::exists(\"no-such\")"),
        ("pub use std::fs", "use c::fs", "fs::exists(\"no-such\")"),
        ("pub use std::fs", "", "c::fs::exists(\"no-such\")"),
        ("pub use std::fs::exists", "use c::exists", "exists(\"no-such\")"),
        ("pub use std::fs::*", "use c::*", "exists(\"no-such\")"),
    ];
    for (re_export, uses, call) in cases {
        let c = format!("{re_export}\n\npub fn one() -> int {{ 1 }}\n");
        let main = format!("mod c\n{uses}\n\nfn main() {{\n    println(\"${{{call}}} ${{c::one()}}\")\n}}\n").replace("(\"no-such\")", "(name)").replace("fn main() {\n", "fn main() {\n    let name = \"no-such\"\n");
        assert_eq!(compiled(&[("main.wj", &main), ("c.wj", &c)]), "false 1\n", "{re_export}, {uses}");
    }
}
