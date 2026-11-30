//! ADR-0049: `for p in mut v` writes the elements of `v`; changing the variable of a by-value loop over a place is
//! WJ0208.
//!
//! Oracle: the old form is refused with the same WJ0208 text by `wj check`, `wj run --interpret` and `wj build`.
//! Differential: the writing form prints the same output interpreted and compiled (`wj run` builds with cargo).

use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const OLD: &str = "struct V2 {\n    x: f32,\n    y: f32,\n}\n\nstruct E {\n    pos: V2,\n    vel: V2,\n}\n\nfn integrate(v: Vec<E>, dt: f32) {\n    for mut p in v {\n        p.pos.x += p.vel.x * dt\n    }\n}\n\nfn main() {\n    let mut es = vec![E { pos: V2 { x: 0.0, y: 0.0 }, vel: V2 { x: 1.0, y: 2.0 } }]\n    integrate(es, 0.5)\n    print(\"${es[0].pos.x}\")\n}\n";

const MESSAGE: &str = "`p` is a copy of an element of `v`: changing it does not change `v`";

/// The writing form over struct elements (a parameter, a local, a field through `self`), numbers, a whole-element
/// assignment, a method that changes its receiver, `break`/`continue`, and a scratch copy that must not write back.
const WRITING: &str = r#"struct V2 {
    x: f32,
    y: f32,
}

struct E {
    pos: V2,
    vel: V2,
    hits: int,
}

impl E {
    fn bump(self) {
        self.hits += 1
    }
}

struct World {
    es: Vec<E>,
}

impl World {
    fn step(self) {
        for e in mut self.es {
            e.hits += 10
        }
    }
}

fn integrate(v: Vec<E>, dt: f32) {
    for p in mut v {
        p.pos.x += p.vel.x * dt
        p.pos.y = p.pos.y + p.vel.y * dt
        p.bump()
    }
}

fn reset(v: Vec<E>) {
    for p in mut v {
        if p.hits > 10 {
            p = E { pos: V2 { x: 9.0, y: 9.0 }, vel: p.vel, hits: p.hits }
        }
    }
}

fn double(xs: Vec<int>) {
    for x in mut xs {
        x *= 2
    }
}

fn main() {
    let mut es = vec![E { pos: V2 { x: 0.0, y: 0.0 }, vel: V2 { x: 1.0, y: 2.0 }, hits: 0 }, E { pos: V2 { x: 1.0, y: 1.0 }, vel: V2 { x: -1.0, y: 0.5 }, hits: 3 }]
    integrate(es, 0.5)
    for e in es {
        print("${e.pos.x} ${e.pos.y} ${e.hits}")
    }
    let mut ns = vec![1, 2, 3, 4]
    double(ns)
    let mut total = 0
    for x in mut ns {
        if x == 4 {
            continue
        }
        x += 1
        total += x
        if x > 6 {
            break
        }
    }
    print("${ns[0]} ${ns[1]} ${ns[2]} ${ns[3]} ${total}")
    for mut s in ns.clone() {
        s += 100
    }
    print("${ns[0]}")
    let mut w = World { es: es }
    w.step()
    reset(w.es)
    print("${w.es[0].pos.x} ${w.es[0].hits} ${w.es[1].pos.x} ${w.es[1].hits}")
}
"#;

const WRITING_OUT: &str = "0.5 1 1\n0.5 1.25 4\n3 4 7 8 10\n3\n9 11 9 14\n";

fn run(dir: &Path, args: &[&str], src: &str) -> (bool, String) {
    let f = dir.join("prog.wj");
    std::fs::write(&f, src).unwrap();
    let o = Command::new(WJ).args(args).arg(&f).current_dir(dir).env("NO_COLOR", "1").output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// The line of the report that carries the code and the message.
fn headline(text: &str) -> Option<String> {
    text.lines().find(|l| l.contains("WJ0208")).map(|l| l[l.find("WJ0208").unwrap()..].to_string())
}

#[test]
fn the_old_form_is_the_same_error_in_check_run_and_build() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut lines = Vec::new();
    for args in [&["check"][..], &["run", "--interpret"][..], &["build", "--no-cargo", "-o", "out"][..]] {
        let (ok, text) = run(tmp.path(), args, OLD);
        assert!(!ok, "`wj {}` accepted a changed copy:\n{text}", args.join(" "));
        let h = headline(&text).unwrap_or_else(|| panic!("`wj {}` did not report WJ0208:\n{text}", args.join(" ")));
        assert!(h.contains(MESSAGE), "`wj {}`: {h}", args.join(" "));
        assert!(text.contains("for p in mut v") && text.contains("v.clone()"), "`wj {}` lacks the two fixes:\n{text}", args.join(" "));
        lines.push(h);
    }
    assert!(lines.windows(2).all(|w| w[0] == w[1]), "the three commands disagree: {lines:?}");
}

#[test]
fn numbers_follow_the_same_rule_and_ranges_and_copies_do_not() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (ok, text) = run(tmp.path(), &["check"], "fn main() {\n    let xs = vec![1, 2]\n    for mut x in xs {\n        x *= 2\n    }\n    print(\"${xs[0]}\")\n}\n");
    assert!(!ok && text.contains("WJ0208"), "a changed number copy was accepted:\n{text}");
    let fine = "fn main() {\n    let xs = vec![1, 2]\n    let mut t = 0\n    for mut i in 0..3 {\n        i += 1\n        t += i\n    }\n    for mut x in xs.clone() {\n        x += 1\n        t += x\n    }\n    for x in xs {\n        t += x\n    }\n    print(\"${t}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["check"], fine);
    assert!(ok && !text.contains("WJ0208"), "a range, a copy or a reading loop was refused:\n{text}");
}

#[test]
fn a_writing_loop_refuses_other_uses_of_its_list() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "fn main() {\n    let mut v = vec![1, 2]\n    for a in mut v {\n        for b in v {\n            a += b\n        }\n    }\n    print(\"${v[0]}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["check"], src);
    assert!(!ok && text.contains("WJ0202") && text.contains("0..v.len()"), "nested use of a written list was accepted:\n{text}");
    let (ok, text) = run(tmp.path(), &["check"], "fn main() {\n    let mut v = vec![1]\n    for mut a in mut v {\n        a += 1\n    }\n}\n");
    assert!(!ok && text.contains("not declared `mut`"), "`for mut a in mut v` was accepted:\n{text}");
}

#[test]
fn the_writing_form_prints_the_same_interpreted_and_compiled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (ok, text) = run(tmp.path(), &["check"], WRITING);
    assert!(ok, "wj check refused the writing form:\n{text}");
    let (ok, interpreted) = run(tmp.path(), &["run", "--interpret"], WRITING);
    assert!(ok && interpreted.ends_with(WRITING_OUT), "interpreted:\n{interpreted}");
    if Command::new("cargo").arg("--version").output().is_err() {
        return;
    }
    let o = Command::new(WJ).args(["run", "prog.wj"]).current_dir(tmp.path()).env("NO_COLOR", "1").output().unwrap();
    let compiled = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "compiled run failed:\n{compiled}{}", String::from_utf8_lossy(&o.stderr));
    assert!(compiled.ends_with(WRITING_OUT), "compiled output differs from interpreted:\ncompiled:\n{compiled}\ninterpreted:\n{interpreted}");
}
