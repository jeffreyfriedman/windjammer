//! Two text arguments that did not build when compiled.
//!
//! `fail(name, line)` calls the function `fail`, never a method `fail` of some type in another file: the method, which
//! keeps its text, made the call hand over `name.to_string()` where the function borrows it. And `n.to_string()` stays
//! at the end of an argument (`&n.to_string()`, `"n ".to_string() + &n.to_string()`): it was taken for a needless
//! text conversion, so the number itself was passed.

#[path = "common/scratch.rs"]
mod scratch;

fn verified(tag: &str, files: &[(&str, &str)]) -> Vec<String> {
    let dir = scratch::Scratch::new(tag);
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.lines().map(str::to_string).collect()
}

const RUNNER: &str = r#"pub struct Runner { pub failed: bool, pub text: string, pub at: usize }

impl Runner {
    pub fn fail(self, code: int, text: string, what: string, at: usize) {
        self.failed = code > 0
        self.text = text
        self.at = at + what.len() as usize
    }
}
"#;

const KIT: &str = r#"fn fail(name: string, k: int, text: string, what: string) {
    println("${name} at ${k}: ${text} ${what}")
}

pub fn each(name: string, lines: Vec<string>) {
    for k in 0..lines.len() {
        let line = lines[k].clone()
        fail(name, k, line, "kept")
        fail(name.clone(), k, line.clone(), "again")
    }
}
"#;

#[test]
fn a_call_by_a_bare_name_never_names_a_method() {
    let main = r#"mod runner
mod kit
use runner::Runner

fn main() {
    let mut r = Runner { failed: false, text: "", at: 0 }
    r.fail(3, "too large", "n", 7)
    println("${r.failed} ${r.text} ${r.at}")
    kit::each("list", ["a", "b"])
}
"#;
    let lines = verified("bare_name", &[("runner.wj", RUNNER), ("kit.wj", KIT), ("main.wj", main)]);
    assert_eq!(lines, ["true too large 8", "list at 0: a kept", "list at 0: a again", "list at 1: b kept", "list at 1: b again"]);
}

#[test]
fn the_text_of_a_number_stays_in_an_argument() {
    let main = r#"struct Log { n: u64 }

impl Log {
    fn put(self, what: string) { println("log ${what}") }
}

fn show(what: string) { println(what) }
fn size(what: string) -> int { what.len() }

fn main() {
    let n: u64 = 42
    let a = "x"
    let log = Log { n: 7 }
    show(&n.to_string())
    show("n ".to_string() + &n.to_string())
    println("${size("n ".to_string() + &n.to_string())} ${size(&log.n.to_string())}")
    log.put(&n.to_string())
    log.put("n ".to_string() + &log.n.to_string())
    log.put(a.to_string() + "b")
    show(a + "b".to_string())
}
"#;
    assert_eq!(verified("number_text", &[("main.wj", main)]), ["42", "n 42", "4 1", "log 42", "log n 7", "log xb", "xb"]);
}
