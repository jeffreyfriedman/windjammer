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

//! A library file that globs a dependency's module (`use dep::ast::*`) and passes a text literal to a method of its own that
//! only reads it. Both libraries are built with `wj build --library`, compiled with rustc and run.

use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn run(cmd: &mut Command) -> String {
    let o = cmd.output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{cmd:?}\n{text}");
    String::from_utf8_lossy(&o.stdout).to_string()
}

#[test]
fn a_library_that_globs_a_dependency_and_passes_literals_compiles_and_runs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (dep, user) = (tmp.path().join("dep"), tmp.path().join("user"));
    write(&dep.join("wj.toml"), "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n");
    write(&dep.join("src/mod.wj"), "pub mod ast\n");
    write(&dep.join("src/ast.wj"), "pub struct Node {\n    pub pos: int,\n}\n");
    write(&user.join("wj.toml"), "[package]\nname = \"user\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n");
    write(&user.join("src/mod.wj"), "pub mod eval\n");
    write(
        &user.join("src/eval.wj"),
        "use dep::ast::*\n\npub struct Eval {\n    pub node: Node,\n    pub msg: string,\n}\n\nimpl Eval {\n    pub fn fail(self, code: int, msg: string, pos: int) {\n        if code > 0 {\n            self.msg = msg\n            self.node = Node { pos: pos }\n        }\n    }\n\n    pub fn run(self, at: int) {\n        self.fail(1, \"say \\\"no\\\"\", at)\n    }\n}\n",
    );
    let build = |pkg: &Path, more: &[&str]| {
        let (src, gen) = (pkg.join("src"), pkg.join("gen"));
        run(Command::new(WJ).arg("build").arg(src).arg("-o").arg(gen).args(["--library", "--module-file", "--no-cargo", "--no-generate-cargo-toml", "--no-lint"]).args(more));
    };
    build(&dep, &[]);
    build(&user, &["--metadata", &format!("dep={}", dep.join("gen/metadata.json").display())]);
    let eval = std::fs::read_to_string(user.join("gen/eval.rs")).unwrap();
    assert!(!eval.contains("use super::Node"), "the glob names the type:\n{eval}");
    write(
        &tmp.path().join("main.rs"),
        "fn main() {\n    let mut e = user::eval::Eval { node: dep::ast::Node { pos: 0 }, msg: String::new() };\n    e.run(7);\n    println!(\"{} {}\", e.msg, e.node.pos);\n}\n",
    );
    let rustc = |args: &[&str]| run(Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-L", "."]).args(args).current_dir(tmp.path()));
    rustc(&["--crate-type", "rlib", "--crate-name", "dep", "dep/gen/lib.rs"]);
    rustc(&["--crate-type", "rlib", "--crate-name", "user", "--extern", "dep=libdep.rlib", "user/gen/lib.rs"]);
    rustc(&["--extern", "dep=libdep.rlib", "--extern", "user=libuser.rlib", "main.rs"]);
    assert_eq!(run(&mut Command::new(tmp.path().join(format!("main{}", std::env::consts::EXE_SUFFIX)))), "say \"no\" 7\n");
}
