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
    let o = Command::new(WJ)
        .arg("check")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

/// `(name, items, body, message)`: refused with WJ0218 and the message.
const REFUSED: &[(&str, &str, &str, &str)] = &[
    ("missing_scalar", "", "bump(a)", "`bump` changes `a`, so the call says `edit`"),
    ("missing_struct", "", "add(p)", "`add` changes `p`, so the call says `edit`"),
    ("missing_field", "", "bump(p.n)", "`bump` changes `p.n`"),
    ("unexpected", "", "println(\"${read(edit p)}\")", "`read` does not change this argument: drop `edit`"),
    ("unexpected_receiverless_method", "", "let n = p.get()\n    bump(edit a)\n    println(\"${n}\")\n    read(edit q)", "`read` does not change this argument"),
    ("not_a_place_call", "fn make() -> int { 1 }", "bump(edit make())", "bind it first: `edit` marks a place"),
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
    // a call through a function value matches the value's type, as a direct call matches the declaration
    ("closure_value_unmarked", "", "let g = |edit w: Vec<int>| w.push(9)\n    g(v)", "`g` changes `v`, so the call says `edit`"),
    ("closure_value_unexpected", "", "let g = |w: Vec<int>| println(\"${w.len()}\")\n    g(edit v)", "`g` does not change this argument"),
    ("fn_type_param_unmarked", "fn apply(f: fn(edit Vec<int>), edit w: Vec<int>) { f(w) }", "apply(put, edit v)", "`f` changes `w`, so the call says `edit`"),
    // a std or undeclared callee takes no `edit`: only a declaration that says `edit` does
    ("std_method_edit", "", "v.push(edit a)", "`push` does not change this argument: drop `edit`"),
    ("constructor_edit", "", "let o = Some(edit a)\n    println(\"${o ?? 0}\")", "`Some` does not change this argument"),
    ("tuple_struct_edit", "struct T(int)", "let t = T(edit a)\n    println(\"${t.0}\")", "`T` does not change this argument"),
    // a method of a value whose type is not known here follows the core types' declarations of its name
    ("core_method_edit_unknown_receiver", "", "println(\"${vec![1, 2].contains(edit a)}\")", "`contains` does not change this argument: drop `edit`"),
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
    ("closure_value_marked", "", "let g = |edit w: Vec<int>| w.push(9)\n    g(edit v)"),
    ("fn_type_param_marked", "fn apply(f: fn(edit Vec<int>), edit w: Vec<int>) { f(edit w) }", "apply(put, edit v)"),
    ("std_method_plain", "", "v.push(a)"),
    // a callee no declaration describes (`std::mem::swap`, another crate's function): its markers are not checked
    ("undeclared_function_edit", "", "std::mem::swap(edit a, edit p.n)"),
    ("core_method_plain_unknown_receiver", "", "println(\"${vec![1, 2].contains(a)}\")"),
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

/// `(name, items, body, code, message)`: the neighbors of WJ0218. WJ0219: two `edit` arguments of one call reach the
/// same place. WJ0220: `&mut` written outside an argument.
const REFUSED_OTHER: &[(&str, &str, &str, &str, &str)] = &[
    // a function named as a value of no declared type is WJ0212 once, whichever way the call through it is written
    ("fn_value_local_marked", "", "let f = put\n    f(edit v)", "WJ0212", "`put` changes its parameter `v`, so it cannot be used as a value"),
    ("fn_value_local_unmarked", "", "let f = put\n    f(v)", "WJ0212", "`put` changes its parameter `v`, so it cannot be used as a value"),
    ("same_place_twice", "", "two(edit p, edit p)", "WJ0219", "two `edit` arguments reach the same place"),
    ("field_of_a_marked_place", "fn both(edit p: P, edit n: int) { p.n += n\n    n += 1 }", "both(edit p, edit p.n)", "WJ0219", "reach the same place"),
    ("two_dynamic_elements", "fn pair(edit a: int, edit b: int) { a += b\n    b += 1 }", "v.push(1)\n    v.push(2)\n    let i = 0\n    let j = 1\n    pair(edit v[i], edit v[j])", "WJ0219", "reach the same place"),
    ("local_mut_ref", "", "let r = &mut a\n    *r += 1", "WJ0220", "`&mut` is not written in Windjammer: use `a` itself"),
    // the receiver of a method is a place too: it may not be an `edit` argument's place as well
    ("receiver_is_the_edit_argument", "struct B { n: int }\nimpl B { fn take_from(self, edit o: B) { self.n += o.n\n    o.n = 0 } }", "let mut b = B { n: 1 }\n    b.take_from(edit b)\n    println(\"${b.n}\")", "WJ0219", "the receiver and an `edit` argument reach the same place"),
    ("receiver_field_is_the_edit_argument", "struct B { n: int }\nimpl B { fn bump_by(self, edit k: int) { self.n += k\n    k = 0 } }", "let mut b = B { n: 1 }\n    b.bump_by(edit b.n)\n    println(\"${b.n}\")", "WJ0219", "the receiver and an `edit` argument reach the same place"),
    ("self_field_is_the_edit_argument", "struct C { n: int }\nimpl C {\n    fn grow(self, edit k: int) { self.n += 1\n    k += 1 }\n    fn run(self) { self.grow(edit self.n) }\n}", "let mut c = C { n: 0 }\n    c.run()\n    println(\"${c.n}\")", "WJ0219", "reach the same place"),
    ("path_call_receiver_is_the_edit_argument", "struct B { n: int }\nimpl B { fn take_from(self, edit o: B) { self.n += o.n\n    o.n = 0 } }", "let mut b = B { n: 1 }\n    B::take_from(edit b, edit b)\n    println(\"${b.n}\")", "WJ0219", "reach the same place"),
    // a callee no declaration describes may not see one place twice either
    ("undeclared_function_same_place_twice", "", "std::mem::swap(edit a, edit a)", "WJ0219", "two `edit` arguments reach the same place"),
    ("undeclared_function_field_of_a_marked_place", "", "std::mem::swap(edit p, edit p.n)", "WJ0219", "reach the same place"),
    // a struct literal's field holds a value: no call is there to take `edit`
    ("struct_field_mut_ref", "struct H { r: int }", "let h = H { r: &mut a }\n    println(\"${h.r}\")", "WJ0220", "a field holds a value"),
    ("local_mut_ref_repointed", "", "let mut r = &mut p\n    r.n += 1\n    r = &mut q\n    r.n += 1", "WJ0220", "use `p` itself"),
];

/// `(name, items, body)`: distinct places in one call check clean.
const ACCEPTED_OTHER: &[(&str, &str, &str)] = &[
    ("two_literal_elements", "fn pair(edit a: int, edit b: int) { a += b\n    b += 1 }", "v.push(1)\n    v.push(2)\n    pair(edit v[0], edit v[1])"),
    ("two_distinct_values", "", "two(edit p, edit q)"),
    ("receiver_and_another_place", "struct B { n: int }\nimpl B { fn take_from(self, edit o: B) { self.n += o.n\n    o.n = 0 } }", "let mut b = B { n: 1 }\n    let mut d = B { n: 2 }\n    b.take_from(edit d)\n    println(\"${b.n} ${d.n}\")"),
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
        if !ok || out.contains("WJ0219") || out.contains("WJ0218") {
            bad.push(format!("--- {name}\n{out}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// WJ0219 reads only the call's own arguments, so it holds whatever decides the callee's markers. One place passed twice
/// is refused on every route the check takes to a call (class gate, docs/testing/INVARIANTS.md): a route that skips the
/// overlap check (as the undeclared-function route once did, returning before it) fails here.
const ONE_PLACE_TWICE: &[(&str, &str, &str)] = &[
    ("declared_function", "", "two(edit p, edit p)"),
    (
        "declared_method_known_receiver",
        "impl P { fn both(self, edit a: P, edit b: P) { a.n += b.n } }",
        "q.both(edit p, edit p)",
    ),
    (
        "receiver_and_argument",
        "impl P { fn take(self, edit o: P) { self.n += o.n } }",
        "p.take(edit p)",
    ),
    (
        "path_call_with_receiver",
        "impl P { fn take(self, edit o: P) { self.n += o.n } }",
        "P::take(edit p, edit p)",
    ),
    ("path_call_undeclared", "", "P::frob(edit a, edit a)"),
    (
        "closure_value",
        "",
        "let g = |edit x: int, edit y: int| x += y\n    g(edit a, edit a)",
    ),
    (
        "fn_value_of_unknown_type",
        "fn add2(edit x: int, edit y: int) { x += y }",
        "let fs = vec![add2]\n    fs[0](edit a, edit a)",
    ),
    (
        "fn_type_parameter",
        "fn apply(f: fn(edit int, edit int), edit x: int) { f(edit x, edit x) }",
        "apply(|edit x: int, edit y: int| x += y, edit a)",
    ),
    (
        "undeclared_std_function",
        "",
        "std::mem::swap(edit a, edit a)",
    ),
    (
        "undeclared_method_known_receiver",
        "",
        "v.frob(edit a, edit a)",
    ),
    (
        "undeclared_method_unknown_receiver",
        "",
        "vec![1].frob(edit a, edit a)",
    ),
    (
        "core_method_name_unknown_receiver",
        "",
        "vec![1].contains(edit a, edit a)",
    ),
];

#[test]
fn one_place_twice_is_refused_whatever_the_callee() {
    let mut bad = Vec::new();
    for (name, items, body) in ONE_PLACE_TWICE {
        let (ok, out) = check(&format!("twice_{name}"), items, body);
        if ok || !out.contains("WJ0219") {
            bad.push(format!("--- {name}: expected WJ0219\n{out}"));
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
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let got = std::fs::read_to_string(&p).unwrap();
    let want = "struct P { n: int }\nfn main() {\n    let mut z = 7\n    z += 1\n    let mut p = P { n: 1 }\n    p.n = 10\n    println(\"${z} ${p.n} ${p.n}\")\n}\n";
    assert_eq!(
        got,
        want,
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let run = Command::new(WJ)
        .args(["run", "--interpret"])
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "8 10 10");
}

/// `wj fix` turns `mut n` into a private copy on its own line, also when the body goes on after `{`.
#[test]
fn fix_gives_the_private_copy_its_own_line() {
    let s = Scratch::new("edit_marker_fix_copy");
    let p = s.join("m.wj");
    let src = "fn one(mut n: int) -> int { n += 1\n    n }\nfn two(mut n: int) -> int {\n    n += 2\n    n\n}\nfn main() {\n    let a = 1\n    println(\"${one(a)} ${two(a)} ${a}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let got = std::fs::read_to_string(&p).unwrap();
    let want = "fn one(n: int) -> int {\n    let mut n = n\n    n += 1\n    n }\nfn two(n: int) -> int {\n    let mut n = n\n    n += 2\n    n\n}\nfn main() {\n    let a = 1\n    println(\"${one(a)} ${two(a)} ${a}\")\n}\n";
    assert_eq!(
        got,
        want,
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let run = Command::new(WJ)
        .args(["run", "--interpret"])
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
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
        let o = Command::new(WJ)
            .args(["run", engine])
            .arg(&p)
            .current_dir(s.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&o.stdout).trim(),
            "2 7 9",
            "{engine}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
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
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        src,
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}

/// A struct literal's `&mut` field names no `edit` (no call is there), and the JSON report carries each refusal's
/// sub-kind (`kind`).
#[test]
fn struct_field_reference_suggests_no_edit_and_json_has_kinds() {
    let (_, out) = check(
        "struct_field_no_edit",
        "struct H { r: int }",
        "let h = H { r: &mut a }\n    println(\"${h.r}\")",
    );
    assert!(out.contains("WJ0220") && !out.contains("edit a"), "{out}");
    let s = Scratch::new("edit_marker_json_kind");
    let p = s.join("m.wj");
    let src = "struct B { n: int }\nimpl B {\n    fn take_from(self, edit o: B) {\n        self.n += o.n\n        o.n = 0\n    }\n}\nfn bump(edit n: int) {\n    n += 1\n}\nfn main() {\n    let mut a = 1\n    let mut b = B { n: 1 }\n    bump(a)\n    b.take_from(edit b)\n    println(\"${a} ${b.n}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .args(["check", "--json"])
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    for kind in ["edit-arg-missing", "receiver-alias"] {
        assert!(
            out.contains(&format!("\"{kind}\"")),
            "no kind {kind}:\n{out}"
        );
    }
}

/// The `local_ref` fix reads tokens: a string, a struct-literal field label, another value's field and a loop label
/// with the reference's name stay as written; a pattern that binds the name again leaves the whole fix to a person.
#[test]
fn fix_renames_only_the_reference() {
    let s = Scratch::new("edit_marker_fix_tokens");
    let p = s.join("m.wj");
    let src = "struct Q { r: int }\nfn main() {\n    let mut z = 7\n    let r = &mut z\n    *r += 1\n    let q = Q { r: 5 }\n    let n = q.r\n    'r: for i in 0..3 {\n        if i == 1 {\n            break 'r\n        }\n    }\n    println(\"r ${*r} ${n} {r}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let got = std::fs::read_to_string(&p).unwrap();
    let want = "struct Q { r: int }\nfn main() {\n    let mut z = 7\n    z += 1\n    let q = Q { r: 5 }\n    let n = q.r\n    'r: for i in 0..3 {\n        if i == 1 {\n            break 'r\n        }\n    }\n    println(\"r ${z} ${n} {r}\")\n}\n";
    assert_eq!(
        got,
        want,
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    // a pattern binding `r` again, and a shorthand field: no fix, the file is untouched
    for (name, tail) in [
        ("pattern", "    let o: int? = Some(3)\n    match o {\n        Some(r) => println(\"${r}\"),\n        None => {}\n    }\n"),
        ("closure_param", "    let f = |r: int| r + 1\n    println(\"${f(1)}\")\n"),
        ("shorthand_field", "    let q = Q {\n        r,\n    }\n    println(\"${q.r}\")\n"),
    ] {
        let p = s.join(format!("{name}.wj"));
        let src = format!("struct Q {{ r: int }}\nfn main() {{\n    let mut z = 7\n    let r = &mut z\n    *r += 1\n{tail}    println(\"${{z}}\")\n}}\n");
        std::fs::write(&p, &src).unwrap();
        let o = Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), src, "{name}: {}", String::from_utf8_lossy(&o.stdout));
    }
}

/// `wj fix` keeps a CRLF file CRLF, and a bodiless trait method loses `mut` with no copy (it has no body to copy in).
#[test]
fn fix_keeps_crlf_and_bodiless_trait_methods() {
    let s = Scratch::new("edit_marker_fix_crlf");
    let p = s.join("m.wj");
    let src = "fn two(mut n: int) -> int {\r\n    n += 2\r\n    n\r\n}\r\nfn main() {\r\n    let mut z = 7\r\n    let r = &mut z\r\n    *r += 1\r\n    println(\"${two(1)} ${z}\")\r\n}\r\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let want = "fn two(n: int) -> int {\r\n    let mut n = n\r\n    n += 2\r\n    n\r\n}\r\nfn main() {\r\n    let mut z = 7\r\n    z += 1\r\n    println(\"${two(1)} ${z}\")\r\n}\r\n";
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        want,
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let p = s.join("t.wj");
    let src = "trait T {\n    fn f(mut n: int) -> int\n}\nstruct S {}\nimpl T for S {\n    fn f(n: int) -> int {\n        n + 1\n    }\n}\nfn main() {\n    println(\"${S::f(1)}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .arg("fix")
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        src.replace("f(mut n", "f(n"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

/// `wj fix --check` counts one rewrite per fix (not per edit) and counts what it cannot fix as manual.
#[test]
fn fix_counts_fixes_and_manual_migrations() {
    let s = Scratch::new("edit_marker_fix_count");
    let p = s.join("m.wj");
    let src = "fn bump(edit n: int) {\n    n += 1\n}\nfn make() -> int {\n    1\n}\nfn main() {\n    let mut z = 7\n    let r = &mut z\n    *r += 1\n    *r += 2\n    bump(edit make())\n    println(\"${z}\")\n}\n";
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ)
        .args(["fix", "--check"])
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains("1 rewrite(s), 1 occurrence(s) need manual migration"),
        "{out}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        src,
        "--check writes nothing"
    );
}
