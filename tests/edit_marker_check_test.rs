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
