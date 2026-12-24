//! WJ0212 (SPEC-OWN-004): a function that changes a parameter is called, never held. A call through a value has no
//! variable of the caller to change, so every engine refuses the value with one error where it is written; a function
//! that changes nothing of its caller's is a value everywhere.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj(args: &[&str], p: &Path) -> Output {
    Command::new(WJ).args(args).arg(p).stdin(Stdio::null()).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn build(p: &Path, out: &Path) -> Output {
    std::fs::create_dir_all(out).unwrap();
    wj(&["build", "--no-cargo", "--no-lint", "-o", out.to_str().unwrap()], p)
}

fn engines(p: &Path, scratch: &Scratch) -> [(&'static str, Output); 4] {
    [
        ("check", wj(&["check"], p)),
        ("walker", wj(&["run", "--interpret", "--engine", "walker"], p)),
        ("resolved", wj(&["run", "--interpret", "--engine", "resolved"], p)),
        ("build", build(p, &scratch.join("out"))),
    ]
}

fn compiled(p: &Path, scratch: &Scratch) -> Result<String, String> {
    let out = scratch.join("out");
    let built = build(p, &out);
    if !built.status.success() {
        return Err(text(&built));
    }
    let rs = out.join("main.rs");
    let bin = scratch.join("prog");
    let rustc = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
    if !rustc.status.success() {
        return Err(text(&rustc));
    }
    Ok(String::from_utf8_lossy(&Command::new(&bin).output().unwrap().stdout).trim_end().to_string())
}

const HEAD: &str = "@derive(Clone)\nstruct P { n: int }\nstruct Sys { run: fn(P), name: string }\nenum Job { Run(fn(P)), Idle }\nimpl P {\n    fn inc(self) { self.n += 1 }\n    fn two(edit p: P) { p.n += 2 }\n}\nfn add(edit p: P) { p.n = p.n + 1 }\nfn bump(edit n: int) { n += 1 }\nfn put(edit v: Vec<int>) { v.push(1) }\nfn fwd(edit p: P) { add(edit p) }\nfn apply(f: fn(P), p: P) { f(p) }\nfn run_impl(f: impl Fn(P), p: P) { f(p) }\nfn run_dyn(f: dyn Fn(P), p: P) { f(p) }\n";

fn program(items: &str, body: &str) -> String {
    format!("{HEAD}{items}\nfn main() {{\n    let mut p = P {{ n: 1 }}\n    let mut ps: Vec<P> = [P {{ n: 1 }}]\n    {body}\n    println(\"${{p.n}} ${{ps[0].n}}\")\n}}\n")
}

/// `(name, items, body, message)`; `^` marks the word the error is at.
const REFUSED: &[(&str, &str, &str, &str)] = &[
    ("bound", "", "let f = ^add\n    f(p)", "`add` changes its parameter `p`"),
    ("bound_annotated", "", "let f: fn(P) = ^add\n    f(p)", "`add` changes its parameter `p`"),
    ("bound_forwarder", "", "let f = ^fwd\n    f(p)", "`fwd` changes its parameter `p`"),
    ("number", "", "let mut n = 1\n    let f = ^bump\n    f(n)", "`bump` changes its parameter `n`"),
    ("list", "", "let mut v = [1]\n    let f = ^put\n    f(v)", "`put` changes its parameter `v`"),
    ("argument", "", "apply(^add, p)", "`add` changes its parameter `p`"),
    ("argument_impl", "", "run_impl(^add, p)", "`add` changes its parameter `p`"),
    ("argument_dyn", "", "run_dyn(^add, p)", "`add` changes its parameter `p`"),
    ("core_argument", "", "ps.iter_mut().for_each(^add)", "`add` changes its parameter `p`"),
    ("field", "", "let s = Sys { run: ^add, name: \"s\" }\n    (s.run)(p)", "`add` changes its parameter `p`"),
    ("listed", "", "let fs = [^add]\n    fs[0](p)", "`add` changes its parameter `p`"),
    ("pushed", "", "let mut fs: Vec<fn(P)> = []\n    fs.push(^add)", "`add` changes its parameter `p`"),
    ("tuple", "", "let t = (^add, 1)", "`add` changes its parameter `p`"),
    ("some", "", "let o = Some(^add)", "`add` changes its parameter `p`"),
    ("payload", "", "let j = Job::Run(^add)", "`add` changes its parameter `p`"),
    ("branch", "", "let f = if p.n > 0 { ^add } else { fwd }", "`add` changes its parameter `p`"),
    ("returned", "fn get() -> fn(P) { ^add }", "let f = get()\n    f(p)", "`add` changes its parameter `p`"),
    ("constant", "const F: fn(P) = ^add", "F(p)", "`add` changes its parameter `p`"),
    ("trait_default", "trait T {\n    fn d(self) -> int {\n        let f = ^add\n        1\n    }\n}", "", "`add` changes its parameter `p`"),
    ("method", "", "let f = P::^inc\n    f(p)", "`inc` changes its receiver"),
    ("method_dotted", "", "let f = P.^inc", "`inc` changes its receiver"),
    ("associated", "", "let f = P::^two\n    f(p)", "`two` changes its parameter `p`"),
    ("self_path", "impl Sys {\n    fn w(edit p: P) { p.n = 3 }\n    fn get(self) -> fn(P) { Self::^w }\n}", "", "`w` changes its parameter `p`"),
    ("declared_edit", "fn addm(edit p: P) { p.n += 1 }", "let f = ^addm\n    f(edit p)", "`addm` changes its parameter `p`"),
    ("formal_without_edit", "fn go(f: fn(P), edit q: P) { f(q) }", "go(^add, edit p)", "`add` changes its parameter `p`"),
    ("closure_bound", "", "let f = |x| add(edit ^x)\n    f(p)", "changes its parameter `x`"),
    ("closure_annotated", "", "let f = |x: P| add(edit ^x)\n    f(p)", "changes its parameter `x`"),
    ("closure_formal_without_edit", "fn go(f: fn(P), q: P) { f(q) }", "go(|x| add(edit ^x), p)", "changes its parameter `x`"),
    ("closure_argument", "", "apply(|x| add(edit ^x), p)", "changes its parameter `x`"),
    ("closure_argument_impl", "", "run_impl(|x| add(edit ^x), p)", "changes its parameter `x`"),
    ("closure_argument_dyn", "", "run_dyn(|x| add(edit ^x), p)", "changes its parameter `x`"),
    ("closure_method_argument", "impl Sys {\n    fn go(self, f: fn(P), q: P) { f(q) }\n}", "let s = Sys { run: |q| println(q.n), name: \"s\" }\n    s.go(|x| add(edit ^x), p)", "changes its parameter `x`"),
    ("closure_of_block", "", "let f = |x| {\n        let k = 1\n        add(edit ^x)\n    }\n    f(p)", "changes its parameter `x`"),
    ("closure_assigns", "", "let f = |x: P| { ^x.n = 9 }\n    f(p)", "changes its parameter `x`"),
    ("closure_assigns_number", "", "let mut n = 1\n    let f = |x: int| { ^x = x + 1 }\n    f(n)", "changes its parameter `x`"),
    ("closure_pushes", "", "let mut v = [1]\n    let f = |x: Vec<int>| put(edit ^x)\n    f(v)", "changes its parameter `x`"),
    ("closure_calls_method", "", "let f = |x: P| ^x.inc()\n    f(p)", "changes its parameter `x`"),
    ("closure_field", "", "let s = Sys { run: |x| add(edit ^x), name: \"s\" }\n    (s.run)(p)", "changes its parameter `x`"),
    ("closure_field_method", "", "let s = Sys { run: |x| ^x.inc(), name: \"s\" }\n    (s.run)(p)", "changes its parameter `x`"),
    ("closure_some", "", "let o = Some(|x| add(edit ^x))", "changes its parameter `x`"),
    ("closure_payload", "", "let j = Job::Run(|x| add(edit ^x))", "changes its parameter `x`"),
    ("closure_pushed", "", "let mut fs: Vec<fn(P)> = []\n    fs.push(|x| add(edit ^x))", "changes its parameter `x`"),
    ("closure_returned", "fn mk() -> fn(P) { |x| add(edit ^x) }", "let f = mk()\n    f(p)", "changes its parameter `x`"),
    ("closure_in_place", "", "(|x| add(edit ^x))(p)", "changes its parameter `x`"),
    ("closure_second_parameter", "", "let f = |k: int, x: P| add(edit ^x)\n    f(1, p)", "changes its parameter `x`"),
    ("closure_shared_item", "", "ps.iter().for_each(|x| add(edit ^x))", "changes its parameter `x`"),
    ("closure_retain", "", "ps.retain(|x| {\n        add(edit ^x)\n        true\n    })", "changes its parameter `x`"),
    ("closure_later_for_each", "", "let f = |x| add(edit ^x)\n    ps.iter_mut().for_each(f)", "changes its parameter `x`"),
];

#[test]
fn a_value_that_would_lose_the_write_is_one_error_on_every_engine() {
    let mut bad = Vec::new();
    for (name, items, body, message) in REFUSED {
        let scratch = Scratch::new("fn_value_refused");
        let p = scratch.join("main.wj");
        let marked = program(items, body);
        let at = marked.find('^').expect("no ^");
        let line = marked[..at].matches('\n').count() + 1;
        let col = at - marked[..at].rfind('\n').map_or(0, |i| i + 1) + 1;
        let source = marked.replacen('^', "", 1);
        std::fs::write(&p, &source).unwrap();
        for (engine, o) in engines(&p, &scratch) {
            let all = text(&o);
            let first = all.lines().position(|l| l.starts_with("error[WJ0212]"));
            let place = first.and_then(|i| all.lines().nth(i + 1)).unwrap_or("");
            let said = first.and_then(|i| all.lines().nth(i)).unwrap_or("");
            let others = all.lines().filter(|l| l.starts_with("error[WJ")).count();
            let expected = if *name == "branch" { 2 } else { 1 };
            let helped = all.contains("directly") && all.contains("return the new value");
            if o.status.success() || others != expected || !said.contains(message) || !place.trim_end().ends_with(&format!("main.wj:{line}:{col}")) || !helped {
                bad.push(format!("{name} {engine}: want {message} at {line}:{col}: {all}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// `(name, items, body, output)`: nothing of the caller's is lost, so every engine runs it.
const ACCEPTED: &[(&str, &str, &str, &str)] = &[
    ("reader", "fn show(q: P) -> int { q.n + 1 }\nfn use_it(f: fn(P) -> int, q: P) -> int { f(q) }", "println(\"${use_it(show, p)}\")", "2\n1 1"),
    ("reader_bound", "fn twice(n: int) -> int { n * 2 }", "let f = twice\n    println(\"${f(4)}\")", "8\n1 1"),
    ("returns_the_new_value", "fn next(n: int) -> int { n + 1 }", "let f = next\n    let mut n: int = 1\n    n = f(n)\n    println(\"${n}\")", "2\n1 1"),
    ("local_copy_list", "fn count(v: Vec<int>) -> int {\n    let mut v = v\n    v.push(1)\n    v.len() as int\n}", "let f = count\n    let v: Vec<int> = [4]\n    println(\"${f(v)}\")", "2\n1 1"),
    ("typed_edit_bound", "", "let f: fn(edit P) = add\n    f(edit p)", "2 1"),
    ("typed_edit_formal", "fn go(f: fn(edit P), edit q: P) { f(edit q) }", "go(add, edit p)\n    go(|x| add(edit x), edit p)", "3 1"),
    ("edit_closure", "", "let f = |edit x: P| add(edit x)\n    f(edit p)", "2 1"),
    ("local_copy", "fn count(n: int) -> int {\n    let mut n = n\n    n += 1\n    n\n}", "let f = count\n    println(\"${f(4)}\")", "5\n1 1"),
    ("direct", "", "add(edit p)\n    fwd(edit p)\n    p.inc()\n    P::two(edit p)", "6 1"),
    ("for_each_item_assigned", "", "ps.iter_mut().for_each(|x| { x.n = 9 })", "1 9"),
    ("closure_copy", "", "let f = |x: P| {\n        let mut c = x.clone()\n        c.n += 1\n        c.n\n    }\n    println(\"${f(p)}\")", "2\n1 1"),
    ("closure_reads", "", "let f = |x: P| x.n + 1\n    println(\"${f(p)}\")", "2\n1 1"),
    ("local_of_that_name", "", "let add = |a: int| a + 1\n    let f = add\n    println(\"${f(1)}\")", "2\n1 1"),
    ("field_of_that_name", "struct H { add: int }", "let h = H { add: 4 }\n    let f = h.add\n    println(\"${f}\")", "4\n1 1"),
    ("closure_parameter_of_that_name", "", "let f = |add: int| add + 1\n    println(\"${f(1)}\")", "2\n1 1"),
];

#[test]
fn a_value_that_loses_nothing_runs_the_same_on_every_engine() {
    let mut bad = Vec::new();
    for (name, items, body, want) in ACCEPTED {
        let scratch = Scratch::new("fn_value_accepted");
        let p = scratch.join("main.wj");
        std::fs::write(&p, program(items, body)).unwrap();
        for (engine, o) in engines(&p, &scratch) {
            let all = text(&o);
            // The style lint on an explicit `.iter_mut()` (W0003) is not what is judged here.
            if all.contains("WJ0212") || (!o.status.success() && !all.contains("error[W0003]")) {
                bad.push(format!("{name} {engine} is refused: {all}"));
            } else if matches!(engine, "walker" | "resolved") && String::from_utf8_lossy(&o.stdout).trim_end() != *want {
                bad.push(format!("{name} {engine}: {all}"));
            }
        }
        let got = compiled(&p, &scratch);
        if got.as_deref() != Ok(want) {
            bad.push(format!("{name} compiled: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// `iter_mut` lends the caller's own items, so a closure may pass them on to a function that changes them.
#[test]
fn an_item_lent_by_iter_mut_may_be_passed_on() {
    let scratch = Scratch::new("fn_value_lent");
    let p = scratch.join("main.wj");
    std::fs::write(&p, program("", "ps.iter_mut().for_each(|x| add(edit x))")).unwrap();
    for (engine, o) in engines(&p, &scratch) {
        let all = text(&o);
        assert!(!all.contains("WJ0212"), "{engine}: {all}");
        if matches!(engine, "walker" | "resolved") {
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim_end(), "1 2", "{engine}: {all}");
        }
    }
}

/// A cleanup callback that changes its own argument works on a copy; the error says how to write that, and what it
/// says compiles and runs.
#[test]
fn the_help_names_the_copy_that_works() {
    let scratch = Scratch::new("fn_value_copy");
    let p = scratch.join("main.wj");
    let items = |param: &str, copy: &str| {
        program(&format!("fn close({param}: P) {{\n{copy}    close_all(edit db)\n}}\nfn close_all(edit q: P) {{\n    q.n = 0\n}}\nfn run(f: fn(P), q: P) {{\n    f(q)\n}}"), "run(close, p.clone())")
    };
    std::fs::write(&p, items("edit db", "")).unwrap();
    for (engine, out) in engines(&p, &scratch) {
        assert!(
            text(&out).contains("(`let mut db = db` works on a copy"),
            "{engine}: {}",
            text(&out)
        );
    }
    std::fs::write(&p, items("db", "    let mut db = db\n")).unwrap();
    let walked = wj(&["run", "--interpret", "--engine", "walker"], &p);
    assert_eq!(String::from_utf8_lossy(&walked.stdout).trim(), "1 1", "{}", text(&walked));
    assert_eq!(compiled(&p, &scratch).as_deref().map(str::trim), Ok("1 1"));
}

/// Two files declare `step`; a name means the one its own file declares or imports.
#[test]
fn a_function_of_another_file_is_judged_by_its_own_declaration() {
    for (import, refused) in [("use crate::writes::step", true), ("use crate::reads::step", false)] {
        let scratch = Scratch::new("fn_value_files");
        std::fs::write(scratch.join("types.wj"), "pub struct P { pub n: int }\n").unwrap();
        std::fs::write(
            scratch.join("writes.wj"),
            "use crate::types::P\npub fn step(edit p: P) { p.n += 1 }\n",
        )
        .unwrap();
        std::fs::write(
            scratch.join("reads.wj"),
            "use crate::types::P\npub fn step(p: P) { println(\"${p.n}\") }\n",
        )
        .unwrap();
        let p = scratch.join("main.wj");
        std::fs::write(&p, format!("mod types\nmod writes\nmod reads\nuse crate::types::P\n{import}\nfn main() {{\n    let p = P {{ n: 1 }}\n    let f = step\n    f(p)\n}}\n")).unwrap();
        for (engine, o) in engines(&p, &scratch) {
            let all = text(&o);
            assert_eq!(all.contains("error[WJ0212]"), refused, "{engine} {import}: {all}");
        }
    }
}

/// A recursive function that writes a struct parameter, called from another file.
#[test]
fn a_recursive_write_reaches_a_caller_in_another_file() {
    let scratch = Scratch::new("fn_value_recursion");
    std::fs::write(scratch.join("tree.wj"), "pub struct T { pub v: Vec<int>, pub n: int }\npub fn inner(edit t: T, k: int) {\n    if k <= 0 {\n        return\n    }\n    t.n += 1\n    inner(edit t, k - 1)\n}\n").unwrap();
    let p = scratch.join("main.wj");
    std::fs::write(&p, "mod tree\nuse crate::tree::{T, inner}\nfn merge(edit t: T, k: int) {\n    inner(edit t, k)\n}\nfn main() {\n    let mut a = T { v: [], n: 0 }\n    merge(edit a, 3)\n    println(\"${a.n}\")\n}\n").unwrap();
    for (engine, o) in engines(&p, &scratch) {
        assert!(o.status.success(), "{engine}: {}", text(&o));
        if matches!(engine, "walker" | "resolved") {
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim_end(), "3", "{engine}");
        }
    }
    assert_eq!(compiled(&p, &scratch).as_deref(), Ok("3"));
}
