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

fn integrate(edit v: Vec<E>, dt: f32) {
    for p in mut v {
        p.pos.x += p.vel.x * dt
        p.pos.y = p.pos.y + p.vel.y * dt
        p.bump()
    }
}

fn reset(edit v: Vec<E>) {
    for p in mut v {
        if p.hits > 10 {
            p = E { pos: V2 { x: 9.0, y: 9.0 }, vel: p.vel, hits: p.hits }
        }
    }
}

fn double(edit xs: Vec<int>) {
    for x in mut xs {
        x *= 2
    }
}

fn main() {
    let mut es = [E { pos: V2 { x: 0.0, y: 0.0 }, vel: V2 { x: 1.0, y: 2.0 }, hits: 0 }, E { pos: V2 { x: 1.0, y: 1.0 }, vel: V2 { x: -1.0, y: 0.5 }, hits: 3 }]
    integrate(edit es, 0.5)
    for e in es {
        println("${e.pos.x} ${e.pos.y} ${e.hits}")
    }
    let mut ns = [1, 2, 3, 4]
    double(edit ns)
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
    println("${ns[0]} ${ns[1]} ${ns[2]} ${ns[3]} ${total}")
    for mut s in ns.clone() {
        s += 100
    }
    println("${ns[0]}")
    let mut w = World { es: es }
    w.step()
    reset(edit w.es)
    println("${w.es[0].pos.x} ${w.es[0].hits} ${w.es[1].pos.x} ${w.es[1].hits}")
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

/// Review H1: Go and JS write the elements too (they once lowered `mut v` to a by-value loop over copies).
#[test]
fn the_writing_form_prints_the_same_on_go_and_js() {
    let tmp = tempfile::TempDir::new().unwrap();
    for (target, tool, args) in [("go", "go", &["run", "."][..]), ("js", "node", &["main.mjs"][..])] {
        let out = format!("out-{target}");
        let (ok, text) = run(tmp.path(), &["build", "--target", target, "--no-cargo", "-o", &out], WRITING);
        assert!(ok, "`wj build --target {target}` refused the writing form:\n{text}");
        if Command::new(tool).arg("--version").output().is_err() && Command::new(tool).arg("version").output().is_err() {
            continue;
        }
        let o = Command::new(tool).args(args).current_dir(tmp.path().join(&out)).output().unwrap();
        let printed = String::from_utf8_lossy(&o.stdout).to_string();
        assert!(o.status.success() && printed.ends_with(WRITING_OUT), "{target} differs:\n{printed}{}", String::from_utf8_lossy(&o.stderr));
    }
}

/// Review H3: a by-value loop never writes back, whatever the shape of its iterable; Rust iterates a copy.
#[test]
fn a_by_value_loop_iterates_a_copy_in_rust() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "struct P {\n    x: int,\n}\n\nfn main() {\n    let ps = [P { x: 1 }]\n    let mut t = 0\n    for mut p in ps.clone() {\n        p.x += 1\n        t += p.x\n    }\n    println(\"${ps[0].x} ${t}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["build", "--no-cargo", "-o", "out"], src);
    assert!(ok, "build failed:\n{text}");
    let rust = std::fs::read_to_string(tmp.path().join("out/prog.rs")).unwrap();
    assert!(!rust.contains("&mut ps"), "a by-value loop borrowed its list mutably:\n{rust}");
    let (ok, text) = run(tmp.path(), &["run", "--interpret"], src);
    assert!(ok && text.ends_with("1 2\n"), "interpreted:\n{text}");
}

/// Review H5: a writing loop takes a whole collection; a slice is refused at parse, never a panic.
#[test]
fn a_writing_loop_over_a_slice_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "fn main() {\n    let mut v = vec![1, 2, 3]\n    for x in mut v[1..] {\n        x += 1\n    }\n    print(\"${v[1]}\")\n}\n";
    for args in [&["check"][..], &["run", "--interpret"][..]] {
        let (ok, text) = run(tmp.path(), args, src);
        assert!(!ok && text.contains("takes a whole collection") && !text.contains("panicked"), "`wj {}`:\n{text}", args.join(" "));
    }
}

/// Review M5: `in &mut v` is not a second spelling of the writing loop.
#[test]
fn the_ampersand_spelling_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (ok, text) = run(tmp.path(), &["check"], "fn main() {\n    let mut v = vec![1]\n    for x in &mut v {\n        x += 1\n    }\n}\n");
    assert!(!ok && text.contains("for .. in mut v"), "`for x in &mut v` was accepted:\n{text}");
}

/// Review M2/M3: one error per loop (WJ0208, not also WJ0051), and the helps keep the loop's own pattern.
#[test]
fn one_error_whose_helps_keep_the_pattern() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (ok, text) = run(tmp.path(), &["check"], "fn main() {\n    let xs = vec![1, 2]\n    for x in xs {\n        x *= 2\n    }\n    print(\"${xs[0]}\")\n}\n");
    assert!(!ok && text.contains("WJ0208") && !text.contains("WJ0051"), "expected WJ0208 alone:\n{text}");
    let src = "fn main() {\n    let pairs = vec![(1, 2)]\n    for (a, mut b) in pairs {\n        b += a\n    }\n    print(\"${pairs[0].1}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["check"], src);
    assert!(!ok && text.contains("for (a, b) in mut pairs") && text.contains("for (a, mut b) in pairs.clone()"), "helps lost the pattern:\n{text}");
}

/// Review M7: `for p in mut v` changes `v` even when the checker cannot name `v`'s type.
#[test]
fn a_writing_loop_needs_a_mut_list_even_untyped() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "fn main() {\n    let v = [1, 2].map(|x| x * 2)\n    for x in mut v {\n        x += 1\n    }\n    print(\"${v[0]}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["check"], src);
    assert!(!ok && text.contains("WJ0051"), "`mut v` on a non-`mut` local was accepted:\n{text}");
}

/// A writing loop over a parameter the function changes (inferred `&mut` from the loop) reborrows it: `&mut v` there would be
/// `&mut &mut Vec`, which rustc refuses (E0277).
#[test]
fn a_writing_loop_over_a_mut_parameter_compiles() {
    if Command::new("cargo").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "struct C {\n    n: int,\n}\n\nimpl C {\n    fn bump(self) {\n        self.n += 1\n    }\n}\n\nfn inferred(cs: Vec<C>) {\n    for c in mut cs {\n        c.bump()\n    }\n}\n\nfn main() {\n    let mut cs = [C { n: 1 }, C { n: 5 }]\n    inferred(cs)\n    println(\"${cs[0].n} ${cs[1].n}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["build", "--no-cargo", "-o", "out"], src);
    assert!(ok, "build failed:\n{text}");
    let rust = std::fs::read_to_string(tmp.path().join("out/prog.rs")).unwrap();
    assert!(!rust.contains("in &mut cs"), "the loop takes `&mut` of a `&mut` parameter (rustc E0277):\n{rust}");
    let (ok, text) = run(tmp.path(), &["run", "--interpret"], src);
    assert!(ok && text.ends_with("2 6\n"), "interpreted:\n{text}");
    let o = Command::new(WJ).args(["run", "prog.wj"]).current_dir(tmp.path()).env("NO_COLOR", "1").output().unwrap();
    let compiled = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success() && compiled.ends_with("2 6\n"), "compiled:\n{compiled}{}", String::from_utf8_lossy(&o.stderr));
}

/// A writing loop's variable has the element type of its list, so a counter assigned into an `int` field is an `int`
/// (`let mut n = 0` then `p.id = n` is `i64`, never `0_i32`, which rustc refuses with E0308).
#[test]
fn a_writing_loop_types_its_variable_by_the_elements() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "struct E {\n    hp: f32,\n    id: int,\n}\n\nfn main() {\n    let mut es: Vec<E> = Vec::new()\n    es.push(E { hp: 1.0, id: 0 })\n    let mut n = 0\n    for e in mut es {\n        n += 1\n        e.hp += n as f32\n        e.id = n\n    }\n    println(\"${es[0].id}\")\n}\n";
    let (ok, text) = run(tmp.path(), &["build", "--no-cargo", "-o", "out"], src);
    assert!(ok, "build failed:\n{text}");
    let rust = std::fs::read_to_string(tmp.path().join("out/prog.rs")).unwrap();
    assert!(rust.contains("let mut n = 0_i64") || rust.contains("let mut n: i64"), "the counter is not an int:\n{rust}");
}

/// A by-value loop over boxed trait objects that calls a method changing its receiver changes copies: WJ0208, as for
/// a struct (the trait's receiver is the one its implementations are compiled with).
#[test]
fn a_changing_call_through_a_trait_object_is_a_changed_copy() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = "pub trait System {\n    fn update(self, dt: f32)\n}\n\npub struct Physics {\n    counter: int,\n}\n\nimpl System for Physics {\n    fn update(self, dt: f32) {\n        self.counter += 1\n    }\n}\n\npub struct Manager {\n    systems: Vec<Box<dyn System>>,\n}\n\nimpl Manager {\n    pub fn tick(self, dt: f32) {\n        for system in self.systems {\n            system.update(dt)\n        }\n    }\n}\n\nfn main() {}\n";
    let (ok, text) = run(tmp.path(), &["check"], src);
    assert!(!ok && text.contains("WJ0208") && text.contains("for system in mut self.systems"), "a changed boxed copy was accepted:\n{text}");
    let (ok, text) = run(tmp.path(), &["check"], &src.replace("in self.systems", "in mut self.systems"));
    assert!(ok, "the writing loop over trait objects was refused:\n{text}");
}
