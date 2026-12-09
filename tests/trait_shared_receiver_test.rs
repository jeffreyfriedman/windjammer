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
    feature = "integration_tests",
))]


//! WJ0203: a trait implementation changes `self` in a method its trait declares `&self`
//! (src/check/local_mut/receiver.rs, ADR-0043).
//!
//! Soundness: every positive is a program whose generated Rust rustc rejects with E0594 or E0596 (recorded with
//! the previous compiler in ADR-0043); `wj check`, `wj build` and `wj run` now refuse it before generating code or
//! running. Precision: every negative is accepted by `wj check`, by rustc on the generated code, and runs.

use std::fs;
use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const HEAD: &str = "pub trait Backend {\n    fn run(&self, n: int) -> int\n}\n\npub struct Stats {\n    pub calls: int,\n}\n\npub struct Gpu {\n    pub calls: int,\n    pub items: Vec<int>,\n    pub stats: Stats,\n}\n\nimpl Gpu {\n    fn bump(self) {\n        self.calls = self.calls + 1\n    }\n    fn peek(self) -> int {\n        self.calls\n    }\n}\n\nfn fill(edit v: Vec<int>) {\n    v.push(1)\n}\n\nfn total(v: Vec<int>) -> int {\n    v.len() as int\n}\n";
const TAIL: &str = "\nfn main() {\n    let mut g = Gpu { calls: 0, items: [1], stats: Stats { calls: 0 } }\n    println(\"${g.run(3)} calls=${g.calls}\")\n}\n";

fn program(receiver: &str, body: &str) -> String {
    format!("{HEAD}\nimpl Backend for Gpu {{\n    fn run({receiver}, n: int) -> int {{\n{body}\n        n * 2\n    }}\n}}\n{TAIL}")
}

fn positives() -> Vec<(&'static str, String)> {
    vec![
        ("field assignment", program("self", "        self.calls = self.calls + 1")),
        ("compound assignment", program("self", "        self.calls += 1")),
        ("nested field", program("self", "        self.stats.calls = n")),
        ("element assignment", program("self", "        self.items[0] = n")),
        ("push on a field", program("self", "        self.items.push(n)")),
        ("clear on a field", program("self", "        self.items.clear()")),
        ("a method of the type that changes self", program("self", "        self.bump()")),
        ("the implementation writes &self itself", program("&self", "        self.calls = n")),
        ("a field lent to a function that changes it", program("self", "        fill(edit self.items)")),
        ("inside an if", program("self", "        if n > 1 {\n            self.calls = n\n        }")),
        ("inside a loop", program("self", "        for i in 0..n {\n            self.items.push(i)\n        }")),
        ("inside a closure", program("self", "        let add = |k: int| self.items.push(k)\n        add(n)")),
        ("the implementation writes &mut self", program("&mut self", "        self.calls = n")),
    ]
}

fn negatives() -> Vec<(&'static str, String)> {
    let mutable = |src: String| src.replace("fn run(&self, n: int) -> int\n", "fn run(&mut self, n: int) -> int\n");
    vec![
        ("reads only", program("self", "        let c = self.calls + self.peek()\n        println(\"${c}\")")),
        ("a local copy of a field", program("self", "        let mut c = self.calls\n        c = c + 1\n        println(\"${c}\")")),
        ("a clone of a field", program("self", "        let mut v = self.items.clone()\n        v.push(n)\n        println(\"${v.len()}\")")),
        ("a field read by a function", program("self", "        let t = total(self.items)\n        println(\"${t}\")")),
        ("another value of the same type", program("self", "        let mut o = Gpu { calls: 0, items: [], stats: Stats { calls: 0 } }\n        o.calls = n\n        o.items.push(n)\n        o.bump()\n        println(\"${o.calls}\")")),
        ("a local named like a field", program("self", "        let mut calls = self.calls\n        calls = calls + n\n        let items = [n]\n        println(\"${calls} ${items.len()}\")")),
        ("loop variables named like fields", program("self", "        let mut t = 0\n        for calls in 0..n {\n            t = t + calls\n        }\n        for items in 0..self.calls {\n            t = t + items\n        }\n        println(\"${t}\")")),
        ("a closure parameter named like a field", program("self", "        let add = |calls: int| calls + 1\n        println(\"${add(self.calls)}\")")),
        ("a copy of a nested field", program("self", "        let mut c = self.stats.calls\n        c += 1\n        println(\"${c}\")")),
        ("the trait declares &mut self: assignment", mutable(program("self", "        self.calls = self.calls + 1"))),
        ("the trait declares &mut self: methods", mutable(program("self", "        self.items.push(n)\n        self.bump()"))),
    ]
}

fn write(dir: &Path, rel: &str, text: &str) -> std::path::PathBuf {
    let f = dir.join(rel);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(&f, text).unwrap();
    f
}

fn run_wj(args: &[&str], cwd: &Path) -> (bool, String) {
    let o = Command::new(WJ).args(args).current_dir(cwd).env("NO_COLOR", "1").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

fn check(src: &str) -> (bool, String) {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "prog.wj", src);
    run_wj(&["check", "prog.wj"], tmp.path())
}

fn pipeline_accepts(src: &str) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "prog.wj", src);
    if !run_wj(&["build", "--no-cargo", "--no-lint", "-o", "out", "prog.wj"], tmp.path()).0 {
        return false;
    }
    Command::new("rustc")
        .args(["--edition", "2021", "-A", "warnings", "--emit=metadata", "--crate-type=bin", "-o"])
        .arg(tmp.path().join("m.rmeta"))
        .arg(tmp.path().join("out/prog.rs"))
        .output()
        .map(|r| r.status.success())
        .unwrap_or(false)
}

#[test]
fn an_implementation_that_changes_self_under_a_shared_receiver_is_wj0203() {
    for (name, src) in positives() {
        let (ok, text) = check(&src);
        assert!(!ok && text.contains("WJ0203"), "[{name}] expected WJ0203:\n{text}\n{src}");
        assert_eq!(text.matches("error[WJ0203]").count(), 1, "[{name}] one report per method:\n{text}");
    }
}

#[test]
fn the_report_points_at_the_change_and_at_the_traits_declaration() {
    let (_, text) = check(&program("self", "        self.calls = self.calls + 1"));
    let expected = [
        "error[WJ0203]: `Gpu::run` changes `self`, but trait `Backend` declares `run(&self)`",
        "  --> prog.wj:34:9",
        "a field of `self` is assigned here",
        "prog.wj:2:12",
        "`Backend::run` declares a shared receiver here",
        "declare `fn run(&mut self, ..)` in trait `Backend`",
    ];
    for line in expected {
        assert!(text.contains(line), "missing `{line}` in:\n{text}");
    }
}

#[test]
fn the_build_and_the_interpreter_refuse_what_check_refuses() {
    for (name, src) in positives().into_iter().take(3) {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "prog.wj", &src);
        let (built, text) = run_wj(&["build", "--no-cargo", "--no-lint", "-o", "out", "prog.wj"], tmp.path());
        assert!(!built && text.contains("WJ0203") && !tmp.path().join("out/prog.rs").exists(), "[{name}] wj build generated code:\n{text}");
        let (ran, text) = run_wj(&["run", "--interpret", "prog.wj"], tmp.path());
        assert!(!ran && text.contains("WJ0203") && !text.contains("calls="), "[{name}] the interpreter ran the program:\n{text}");
    }
}

#[test]
fn negatives_are_accepted_by_check_by_rustc_and_run() {
    let rustc = Command::new("rustc").arg("--version").output().is_ok();
    let mut bad = Vec::new();
    for (name, src) in negatives() {
        let (ok, text) = check(&src);
        if !ok || text.contains("WJ0203") {
            bad.push(format!("[{name}] false positive:\n{text}"));
            continue;
        }
        if rustc && !pipeline_accepts(&src) {
            bad.push(format!("[{name}] the pipeline rejects a negative program:\n{src}"));
        }
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "prog.wj", &src);
        let (ran, out) = run_wj(&["run", "--interpret", "prog.wj"], tmp.path());
        if !ran || !out.contains("calls=") {
            bad.push(format!("[{name}] the interpreter refuses a negative program:\n{out}"));
        }
    }
    assert!(bad.is_empty(), "{} negative(s) wrong: {}", bad.len(), bad.join("\n---\n"));
}

fn package(root: &Path, name: &str, deps: &str) {
    write(root, &format!("{name}/wj.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n{deps}"));
}

const ADAPTER: &str = "use port_core::Backend\n\npub struct Gpu {\n    pub calls: int,\n}\n\nimpl Backend for Gpu {\n    fn run(self, n: int) -> int {\n        self.calls = self.calls + 1\n        n * 2\n    }\n}\n";

/// The trait is declared in a Windjammer path dependency (a port crate), the implementation in the adapter.
#[test]
fn a_trait_of_a_path_dependency_is_the_contract_too() {
    for (receiver, refused) in [("&self", true), ("&mut self", false)] {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        package(t, "port_core", "");
        write(t, "port_core/src/mod.wj", &format!("pub trait Backend {{\n    fn run({receiver}, n: int) -> int\n}}\n"));
        package(t, "adapter", "port_core = { path = \"../port_core\" }\n");
        write(t, "adapter/src/mod.wj", ADAPTER);
        let (ok, text) = run_wj(&["check", "."], &t.join("adapter"));
        assert_eq!(text.contains("WJ0203"), refused, "trait declares `{receiver}`:\n{text}");
        assert_eq!(ok, !refused, "trait declares `{receiver}`:\n{text}");
        if refused {
            assert!(text.contains("`Backend::run` declares `&self` at ") && text.contains("mod.wj:2:12"), "the note names the declaration:\n{text}");
        }
    }
}

/// The trait in another file of the program; a trait name two modules declare with different receivers decides nothing.
#[test]
fn a_trait_in_another_module_counts_and_disagreeing_homonyms_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    package(t, "app", "");
    write(t, "app/src/mod.wj", "pub mod ports\npub mod gpu\n");
    write(t, "app/src/ports.wj", "pub trait Backend {\n    fn run(&self, n: int) -> int\n}\n");
    write(t, "app/src/gpu.wj", &ADAPTER.replace("use port_core::Backend", "use crate::ports::Backend"));
    let (ok, text) = run_wj(&["check", "."], &t.join("app"));
    assert!(!ok && text.contains("WJ0203") && text.contains("ports.wj:2:12"), "{text}");

    write(t, "app/src/mod.wj", "pub mod ports\npub mod other\npub mod gpu\n");
    write(t, "app/src/other.wj", "pub trait Backend {\n    fn run(&mut self, n: int) -> int\n}\n");
    let (_, text) = run_wj(&["check", "."], &t.join("app"));
    assert!(!text.contains("WJ0203"), "two `Backend` traits disagree, nothing is decided:\n{text}");
}
