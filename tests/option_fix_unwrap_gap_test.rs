//! `wj fix` never silently skips an `unwrap_or`: every call becomes `??` (parenthesized where the grouping needs it)
//! or is listed as a manual migration with file:line and a reason, and is counted in the summary.
//! Synthetic fixtures only.

use std::process::Command;
use tempfile::TempDir;

const PROGRAM: &str = r#"struct Board {
    topics: Vec<string>?,
    ok: bool?,
}

struct Node {
    min_act: int?,
}

struct Gate {
    left: int,
}

impl Gate {
    fn failure(self, n: int) -> string? {
        if n > 0 {
            Some("g${n}")
        } else {
            None
        }
    }

    fn drop_node(self, name: string) -> string {
        "drop ${name}"
    }

    fn run(self) -> Vec<string> {
        let mut out = []
        let mut next = self.failure(self.left)
        while next.is_some() {
            let dropped = next.unwrap_or("")
            out.push(self.drop_node(dropped))
            next = None
        }
        out
    }
}

fn shapes(b: Board, n: Node, act: int, topic: string) -> string {
    let unary = !b.ok.unwrap_or(false)
    let empty = b.topics.unwrap_or([]).len() == 0
    let has = b.topics.unwrap_or([]).contains(topic)
    let cmp = n.min_act.unwrap_or(0) > act
    "${unary} ${empty} ${has} ${cmp}"
}

fn parsed(s: string) -> Result<int, string> {
    if s == "a" {
        Ok(1)
    } else {
        Err("bad")
    }
}

fn main() {
    let b = Board { topics: Some(["x"]), ok: None }
    let n = Node { min_act: Some(3) }
    println(shapes(b, n, 2, "x"))
    let b2 = Board { topics: None, ok: Some(true) }
    let n2 = Node { min_act: None }
    println(shapes(b2, n2, 2, "x"))
    let g = Gate { left: 4 }
    println(g.run().join(","))
    let r = parsed("z").unwrap_or(7) + parsed("a").unwrap_or(9)
    println("${r}")
}
"#;

fn wj(args: &[&str], dir: &std::path::Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_wj")).args(args).current_dir(dir).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr))
}

fn output_lines(text: &str) -> Vec<String> {
    text.lines().filter(|l| !l.starts_with("warn") && !l.contains("-->") && !l.trim().is_empty()).map(String::from).collect()
}

fn setup(src: &str) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("main.wj");
    std::fs::write(&f, src).unwrap();
    (dir, f)
}

#[test]
fn every_unwrap_or_shape_is_rewritten_with_needed_parentheses() {
    let (dir, f) = setup(PROGRAM);
    let (ok, want) = wj(&["run", "--interpret", "main.wj"], dir.path());
    assert!(ok, "{want}");

    let (ok, out) = wj(&["fix", "main.wj"], dir.path());
    assert!(ok, "{out}");
    let fixed = std::fs::read_to_string(&f).unwrap();
    assert!(!fixed.contains("unwrap_or"), "an unwrap_or was left behind:\n{fixed}");
    for line in [
        "let unary = !(b.ok ?? false)",
        "let empty = (b.topics ?? []).len() == 0",
        "let has = (b.topics ?? []).contains(topic)",
        "let cmp = (n.min_act ?? 0) > act",
        "let dropped = next ?? \"\"",
        "let r = (parsed(\"z\") ?? 7) + (parsed(\"a\") ?? 9)",
    ] {
        assert!(fixed.contains(line), "missing `{line}` in\n{fixed}");
    }
    assert!(out.contains("0 occurrence(s) need manual migration"), "{out}");

    let (ok, got) = wj(&["run", "--interpret", "main.wj"], dir.path());
    assert!(ok, "{got}");
    assert_eq!(output_lines(&got), output_lines(&want), "behaviour changed by wj fix");
    let (ok, chk) = wj(&["check", "main.wj"], dir.path());
    assert!(ok, "the rewritten program does not check:\n{chk}");
}

#[test]
fn a_declined_site_is_listed_and_counted() {
    // an eager default that calls a function is not rewritten (`??` would evaluate it lazily)
    let src = "fn next() -> int {\n    5\n}\n\nfn main() {\n    let a: int? = None\n    let n = a.unwrap_or(next())\n    println(\"${n}\")\n}\n";
    let (dir, f) = setup(src);
    let (ok, out) = wj(&["fix", "main.wj"], dir.path());
    assert!(ok, "{out}");
    assert_eq!(std::fs::read_to_string(&f).unwrap().matches("unwrap_or(next())").count(), 1);
    assert!(out.contains("main.wj:7: `unwrap_or` needs manual migration"), "{out}");
    assert!(out.contains("1 occurrence(s) need manual migration"), "{out}");
}

#[test]
fn after_fix_check_is_clean_and_no_unwrap_or_is_unaccounted() {
    let mixed = format!("{PROGRAM}\nfn eager(a: int?) -> int {{\n    a.unwrap_or(five())\n}}\n\nfn five() -> int {{\n    5\n}}\n\nfn shown(a: int?) -> string {{\n    \"v ${{a.unwrap_or(0)}}\"\n}}\n\nfn lt(a: int?, b: int?) -> bool {{\n    a.unwrap_or(0) < b.unwrap_or(0)\n}}\n");
    let (dir, f) = setup(&mixed);
    let (ok, out) = wj(&["fix", "main.wj"], dir.path());
    assert!(ok, "{out}");
    let fixed = std::fs::read_to_string(&f).unwrap();
    let (ok, chk) = wj(&["fix", "--check", "main.wj"], dir.path());
    assert!(ok, "a second fix would still change the file: {chk}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), fixed);
    // every remaining unwrap_or is a manual migration the summary counts
    let left = fixed.lines().filter(|l| l.contains(".unwrap_or(") || l.contains(".unwrap_or_else(")).count();
    let listed = chk.lines().filter(|l| l.contains("`unwrap_or` needs manual migration")).count();
    assert_eq!(left, listed, "silent skip:\n{fixed}\n{chk}");
    assert!(chk.contains(&format!("{left} occurrence(s) need manual migration")), "{chk}");
}
