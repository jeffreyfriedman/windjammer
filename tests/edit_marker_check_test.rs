//! WJ0218: the explicit parameter marker `edit` in `wj check` (`src/check/local_mut/edit_marker.rs`). Each case is a
//! whole program; refused programs name the rewrite, accepted ones check clean.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const HEAD: &str = "struct P { n: int }\nimpl P {\n    fn up(self) { self.n += 1 }\n    fn get(self) -> int { self.n }\n}\nfn bump(edit n: int) { n += 1 }\nfn add(edit p: P) { p.n += 1 }\nfn put(edit v: Vec<int>) { v.push(1) }\nfn read(p: P) -> int { p.n }\nfn two(edit a: P, edit b: P) { a.n += 1\n    b.n += 1 }\n";

fn check(name: &str, items: &str, body: &str) -> (bool, String) {
    let s = Scratch::new(&format!("edit_marker_check_{name}"));
    let p = s.join("m.wj");
    std::fs::write(&p, format!("{HEAD}{items}\nfn main() {{\n    let mut a = 1\n    let mut p = P {{ n: 1 }}\n    let mut q = P {{ n: 1 }}\n    let mut v: Vec<int> = []\n    {body}\n    println(\"${{a}} ${{p.n}} ${{q.n}} ${{v.len()}}\")\n}}\n")).unwrap();
    let o = Command::new(WJ).arg("check").arg(&p).stdin(Stdio::null()).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// `(name, items, body, message)`: refused with WJ0218 and the message.
const REFUSED: &[(&str, &str, &str, &str)] = &[
    ("missing_scalar", "", "bump(a)", "`bump` changes `a`, so the call says `edit`"),
    ("missing_struct", "", "add(p)", "`add` changes `p`, so the call says `edit`"),
    ("missing_field", "", "bump(p.n)", "`bump` changes `p.n`"),
    ("unexpected", "", "println(\"${read(edit p)}\")", "`read` does not change this argument: drop `edit`"),
    ("unexpected_receiverless_method", "", "let n = p.get()\n    bump(edit a)\n    println(\"${n}\")\n    read(edit q)", "`read` does not change this argument"),
    ("not_a_place_call", "fn make() -> int { 1 }", "bump(edit make())", "`edit` marks a place"),
    ("not_a_place_binary", "", "bump(edit a + 1)", "`edit` marks a place"),
    ("not_a_place_const", "const K: int = 4", "bump(edit K)", "`edit` marks a place"),
    ("param_write_scalar", "fn inc(n: int) { n += 1 }", "inc(a)", "parameter `n` is changed but is not declared `edit`"),
    ("param_write_field", "fn set(p: P) { p.n = 3 }", "set(p)", "parameter `p` is changed but is not declared `edit`"),
    ("param_write_method", "fn grow(v: Vec<int>) { v.push(3) }", "grow(v)", "parameter `v` is changed but is not declared `edit`"),
    ("param_write_receiver_method", "fn tick(p: P) { p.up() }", "tick(p)", "parameter `p` is changed but is not declared `edit`"),
    ("param_forwarded_unmarked", "fn fwd(p: P) { add(edit p) }", "fwd(p)", "parameter `p` is changed but is not declared `edit`"),
    ("path_call_receiver", "", "P::up(q)", "`up` changes `q`, so the call says `edit`"),
    ("old_mut_ref_argument", "", "bump(&mut a)", "`&mut` is the old spelling of a changed argument: write `edit a`"),
    ("old_mut_ref_param", "fn old(x: &mut int) { *x += 1 }", "bump(edit a)", "the old spelling of a changed parameter: write `edit x: int`"),
    ("old_mut_param", "fn copy(mut n: int) -> int { n += 1\n    n }", "println(\"${copy(a)}\")", "a `mut` parameter is not a form"),
    // the coordinator's question (interpreter lane): an `edit` parameter is never rebound to another reference
    ("rebind_edit_param_to_reference", "fn swap_in(edit p: P, edit o: P) { p = &mut o }", "swap_in(edit p, edit q)", "parameter `p` cannot be pointed at another place"),
    ("macro_reads", "", "println(\"{}\", edit a)", "only reads its arguments"),
    // a pipe has no place for the marker: the call is written out
    ("pipe_into_edit", "", "p |> add", "a pipe passes a value: call it directly, `add(edit p)`"),
    ("impl_edit_trait_plain", "trait Op { fn go(self, p: P) }\nstruct O {}\nimpl Op for O { fn go(self, edit p: P) { p.n += 1 } }", "O {}.go(edit p)", "`O::go` declares `edit p`, but trait `Op` declares `p` without `edit`"),
    ("impl_plain_trait_edit", "trait Op { fn go(self, edit p: P) }\nstruct O {}\nimpl Op for O { fn go(self, p: P) { println(\"${p.n}\") } }", "O {}.go(p)", "trait `Op` declares `edit p`, but `O::go` declares `p` without `edit`"),
];

/// `(name, items, body)`: checks clean.
const ACCEPTED: &[(&str, &str, &str)] = &[
    ("marked_scalar", "", "bump(edit a)"),
    ("marked_field", "", "bump(edit p.n)"),
    ("marked_list", "", "put(edit v)"),
    ("let_mut_passed_to_read_only", "", "println(\"${read(p)}\")"),
    ("two_fields_of_one_value", "struct W { a: P, b: P }", "let mut w = W { a: P { n: 1 }, b: P { n: 2 } }\n    two(edit w.a, edit w.b)"),
    ("forwarded_edit", "fn fwd(edit p: P) { add(edit p) }", "fwd(edit p)"),
    ("private_copy", "fn plus(n: int) -> int {\n    let mut n = n\n    n += 1\n    n\n}", "a = plus(a)"),
    ("whole_value_assignment_writes_through", "fn reset(edit p: P) { p = P { n: 0 } }", "reset(edit p)"),
    ("path_call_receiver_marked", "", "P::up(edit q)"),
    ("path_call_reader", "", "println(\"${P::get(q)}\")"),
    ("method_call_receiver_unmarked", "", "q.up()"),
    ("for_mut_loop", "", "for x in mut v {\n        x += 1\n    }"),
    ("impl_follows_trait_edit", "trait Op { fn go(self, edit p: P) }\nstruct O {}\nimpl Op for O { fn go(self, edit p: P) { p.n += 1 } }", "O {}.go(edit p)"),
    ("a_parameter_named_edit", "fn twice(edit: int) -> int { edit * 2 }", "println(\"${twice(a)}\")"),
];

#[test]
fn refused_with_the_rewrite() {
    let mut bad = Vec::new();
    for (name, items, body, message) in REFUSED {
        let (ok, out) = check(name, items, body);
        if ok || !out.contains("WJ0218") || !out.contains(message) {
            bad.push(format!("--- {name}: expected WJ0218 `{message}`\n{out}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn accepted_clean() {
    let mut bad = Vec::new();
    for (name, items, body) in ACCEPTED {
        let (ok, out) = check(name, items, body);
        if !ok || out.contains("WJ0218") {
            bad.push(format!("--- {name}\n{out}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// An `edit` argument rooted at an immutable `let` is WJ0051 (ADR-0002), with its `mut` fix.
#[test]
fn marked_immutable_local_is_wj0051() {
    let (ok, out) = check("immutable_root", "", "let b = 1\n    bump(edit b)");
    assert!(!ok && out.contains("WJ0051"), "{out}");
}

/// `(name, items, body, code, message)`: the neighbours of WJ0218. WJ0219: two `edit` arguments of one call reach the
/// same place. WJ0220: `&mut` written outside an argument.
const REFUSED_OTHER: &[(&str, &str, &str, &str, &str)] = &[
    ("same_place_twice", "", "two(edit p, edit p)", "WJ0219", "two `edit` arguments reach the same place"),
    ("field_of_a_marked_place", "fn both(edit p: P, edit n: int) { p.n += n\n    n += 1 }", "both(edit p, edit p.n)", "WJ0219", "reach the same place"),
    ("two_dynamic_elements", "fn pair(edit a: int, edit b: int) { a += b\n    b += 1 }", "v.push(1)\n    v.push(2)\n    let i = 0\n    let j = 1\n    pair(edit v[i], edit v[j])", "WJ0219", "reach the same place"),
    ("local_mut_ref", "", "let r = &mut a\n    *r += 1", "WJ0220", "`&mut` is not written in Windjammer: use `a` itself"),
    ("local_mut_ref_repointed", "", "let mut r = &mut p\n    r.n += 1\n    r = &mut q\n    r.n += 1", "WJ0220", "use `p` itself"),
];

/// `(name, items, body)`: distinct places in one call check clean.
const ACCEPTED_OTHER: &[(&str, &str, &str)] = &[
    ("two_literal_elements", "fn pair(edit a: int, edit b: int) { a += b\n    b += 1 }", "v.push(1)\n    v.push(2)\n    pair(edit v[0], edit v[1])"),
    ("two_distinct_values", "", "two(edit p, edit q)"),
];

#[test]
fn overlap_and_local_references_are_refused() {
    let mut bad = Vec::new();
    for (name, items, body, code, message) in REFUSED_OTHER {
        let (ok, out) = check(name, items, body);
        if ok || !out.contains(code) || !out.contains(message) {
            bad.push(format!("--- {name}: expected {code} `{message}`\n{out}"));
        }
    }
    for (name, items, body) in ACCEPTED_OTHER {
        let (ok, out) = check(name, items, body);
        if !ok || out.contains("WJ0219") {
            bad.push(format!("--- {name}\n{out}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `wj fix` rewrites `let r = &mut z` to the place itself, and leaves a re-pointed reference for a person.
#[test]
fn fix_names_the_place_instead_of_the_reference() {
    let s = Scratch::new("edit_marker_fix_local_ref");
    let p = s.join("m.wj");
    let src = "struct P { n: int }\nfn main() {\n    let mut z = 7\n    let r = &mut z\n    *r += 1\n    let mut p = P { n: 1 }\n    let rp = &mut p\n    rp.n = 10\n    println(\"${z} ${p.n} ${rp.n}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
    let got = std::fs::read_to_string(&p).unwrap();
    let want = "struct P { n: int }\nfn main() {\n    let mut z = 7\n    z += 1\n    let mut p = P { n: 1 }\n    p.n = 10\n    println(\"${z} ${p.n} ${p.n}\")\n}\n";
    assert_eq!(got, want, "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let run = Command::new(WJ).args(["run", "--interpret"]).arg(&p).stdin(Stdio::null()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "8 10 10");
}

/// `wj fix` turns `mut n` into a private copy on its own line, also when the body goes on after `{`.
#[test]
fn fix_gives_the_private_copy_its_own_line() {
    let s = Scratch::new("edit_marker_fix_copy");
    let p = s.join("m.wj");
    let src = "fn one(mut n: int) -> int { n += 1\n    n }\nfn two(mut n: int) -> int {\n    n += 2\n    n\n}\nfn main() {\n    let a = 1\n    println(\"${one(a)} ${two(a)} ${a}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
    let got = std::fs::read_to_string(&p).unwrap();
    let want = "fn one(n: int) -> int {\n    let mut n = n\n    n += 1\n    n }\nfn two(n: int) -> int {\n    let mut n = n\n    n += 2\n    n\n}\nfn main() {\n    let a = 1\n    println(\"${one(a)} ${two(a)} ${a}\")\n}\n";
    assert_eq!(got, want, "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let run = Command::new(WJ).args(["run", "--interpret"]).arg(&p).stdin(Stdio::null()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "2 3 1");
}

/// A function type and a closure carry the marker (design 2.4): `fn(edit Vec<int>)`, `|edit v: Vec<int>|`, and a
/// call through either says `edit`. The write reaches the caller on both engines.
#[test]
fn function_types_and_closures_carry_edit() {
    let s = Scratch::new("edit_marker_fn_types");
    let p = s.join("m.wj");
    let src = "fn fill(edit v: Vec<int>) {\n    v.push(7)\n}\n\nfn apply(f: fn(edit Vec<int>), edit v: Vec<int>) {\n    f(edit v)\n}\n\nfn main() {\n    let mut a: Vec<int> = []\n    apply(fill, edit a)\n    let g = |edit w: Vec<int>| w.push(9)\n    g(edit a)\n    println(\"${a.len()} ${a[0]} ${a[1]}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine]).arg(&p).current_dir(s.path()).stdin(Stdio::null()).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "2 7 9", "{engine}: {}", String::from_utf8_lossy(&o.stderr));
    }
}

/// `wj fix` leaves a pipe into an `edit` parameter alone (there is nowhere to put the marker), so a second run
/// changes nothing; the error names the direct call instead.
#[test]
fn fix_leaves_a_pipe_into_edit_for_the_direct_call() {
    let s = Scratch::new("edit_marker_fix_pipe");
    let p = s.join("m.wj");
    let src = "struct P { n: int }\nfn add(edit q: P) {\n    q.n += 1\n}\nfn main() {\n    let mut p = P { n: 1 }\n    p |> add\n    println(\"${p.n}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), src, "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
