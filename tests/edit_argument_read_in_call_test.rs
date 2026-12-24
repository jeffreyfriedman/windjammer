//! `add_twice(edit x, x)`: a plain argument that reads the place an `edit` argument of the same call lends is the value
//! from before the call (SPEC-EXPR-007: arguments are evaluated before the body runs). The interpreter and the compiled
//! program print the same lines; the Rust backend used to emit `add_twice(&mut x, x)`, which rustc rejects (E0503).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn program(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/edit_argument_read_programs/{name}.wj"))
}

fn stdout_of(what: &str, cmd: &mut Command) -> String {
    let out = cmd
        .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{what} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Run `name` interpreted and compiled, check both against its `// expect:` lines, and return the generated Rust.
fn same_in_both_engines(name: &str) -> String {
    let src = program(name);
    let want: String = std::fs::read_to_string(&src)
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("// expect: "))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(!want.is_empty(), "{name} has no `// expect:` lines");
    let got = stdout_of(
        "wj run --interpret",
        Command::new(WJ).args(["run", "--interpret"]).arg(&src),
    );
    assert_eq!(got, want, "{name} interpreted");

    let out = Scratch::new(&format!("edit-argument-read-{name}"));
    stdout_of(
        "wj build",
        Command::new(WJ)
            .args(["build", "--no-cargo", "--no-lint", "-o"])
            .arg(&out)
            .arg(&src),
    );
    let rust = out.join(format!("{name}.rs"));
    let bin = out.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    stdout_of(
        "rustc",
        Command::new("rustc")
            .args(["--edition", "2021", "-A", "warnings", "-o"])
            .arg(&bin)
            .arg(&rust),
    );
    assert_eq!(
        stdout_of("the compiled program", &mut Command::new(&bin)),
        want,
        "{name} compiled"
    );
    std::fs::read_to_string(&rust).unwrap()
}

#[test]
fn every_kind_of_place_is_read_before_the_call() {
    let rust = same_in_both_engines("places");
    assert!(
        rust.contains("{ let __wj_arg1 = x; add_twice(&mut x, __wj_arg1) }"),
        "{rust}"
    );
}

#[test]
fn every_form_of_call_reads_the_place_first() {
    let rust = same_in_both_engines("calls");
    // `self.y` is another place than `self.x`: nothing is evaluated ahead
    assert!(rust.contains("        add(&mut self.x, self.y);"), "{rust}");
}
