//! A scalar or string parameter declared `edit` and passed with `edit` is the caller's value (SPEC-OWN-004) in the walker, the resolved interpreter and compiled Rust. Each `tests/fixtures/written_params/*.wj` prints its
//! `.out` on all three; a program the rule refuses is refused by all three with the same code.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn interpreted(p: &Path, engine: &str) -> Output {
    Command::new(WJ).args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(p).stdin(Stdio::null()).output().unwrap()
}

fn built(p: &Path, out: &Path) -> Output {
    std::fs::create_dir_all(out).unwrap();
    Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(out).arg(p).stdin(Stdio::null()).output().unwrap()
}

fn printed(o: Output) -> Result<String, String> {
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into())
    }
}

fn compiled(p: &Path, scratch: &Scratch) -> Result<String, String> {
    let out = scratch.join("out");
    printed(built(p, &out))?;
    let rs = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "rs")).expect("no .rs emitted");
    let bin = scratch.join("prog");
    printed(Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap())?;
    printed(Command::new(&bin).output().unwrap())
}

fn fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/written_params");
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wj")).collect();
    v.sort();
    v
}

#[test]
fn every_engine_writes_the_callers_value() {
    let programs = fixtures();
    assert!(programs.len() >= 20, "only {} programs", programs.len());
    let mut bad = Vec::new();
    for p in &programs {
        let want = std::fs::read_to_string(p.with_extension("out")).unwrap();
        let scratch = Scratch::new("written_params");
        for (engine, got) in [
            ("walker", printed(interpreted(p, "walker"))),
            ("resolved", printed(interpreted(p, "resolved"))),
            ("compiled", compiled(p, &scratch)),
        ] {
            if got.as_deref() != Ok(want.trim_end()) {
                bad.push(format!("{} {engine}: want {want:?}, got {got:?}", p.file_stem().unwrap().to_string_lossy()));
            }
        }
    }
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

/// Writing through needs a variable declared `mut` (ADR-0002); a written scalar parameter is no exception.
#[test]
fn an_immutable_local_is_refused_by_every_engine() {
    let scratch = Scratch::new("written_params_immut");
    for (i, (body, call)) in [
        ("x += 1", "f(edit a)"),
        ("x = x + 1", "f(edit a)"),
        ("x += 1\n    return x * 2", "println(\"${f(edit a)}\")"),
    ]
    .iter()
    .enumerate()
    {
        let p = scratch.join(format!("immut{i}.wj"));
        std::fs::write(&p, format!("fn f(edit x: int){} {{\n    {body}\n}}\nfn main() {{\n    let a = 1\n    {call}\n    println(\"${{a}}\")\n}}\n", if body.contains("return") { " -> int" } else { "" })).unwrap();
        for (engine, o) in [
            ("walker", interpreted(&p, "walker")),
            ("resolved", interpreted(&p, "resolved")),
            ("compiled", built(&p, &scratch.join(format!("out{i}")))),
        ] {
            let all = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            assert!(!o.status.success() && all.contains("WJ0051"), "{engine} case {i}: {all}");
        }
    }
}

/// Through a trait, an implementation's write is the trait's: a generic or `dyn` caller needs `mut` as well.
#[test]
fn an_immutable_local_is_refused_through_a_trait() {
    let scratch = Scratch::new("written_params_trait");
    let p = scratch.join("m.wj");
    for call in [
        "fn go(t: &dyn T, d: int) -> int { t.m(edit d) }",
        "fn go<U: T>(t: &U, d: int) -> int { t.m(edit d) }",
    ] {
        let call = call
            .replace(", d: int) -> int { t", ") -> int {\n    let d = 1\n    t")
            .replace("m(edit d) }", "m(edit d)\n}");
        std::fs::write(&p, format!("trait T {{\n    fn m(self, edit d: int) -> int\n}}\nstruct P {{ n: int }}\nimpl T for P {{\n    fn m(self, edit d: int) -> int {{\n        d += self.n\n        d * 2\n    }}\n}}\n{call}\nfn main() {{\n    let p = P {{ n: 2 }}\n    println(\"${{go(&p)}}\")\n}}\n")).unwrap();
        let o = interpreted(&p, "walker");
        let all = text(&o);
        assert!(!o.status.success() && all.contains("WJ0051"), "{call}: {all}");
    }
}

/// A local that shadows a constant is a variable; the interpreters must not take it for the constant.
#[test]
fn a_local_that_shadows_a_constant_is_written() {
    let scratch = Scratch::new("written_params_shadow");
    let p = scratch.join("m.wj");
    std::fs::write(&p, "const K: int = 4\nfn g(edit x: int) { x += 10 }\nfn main() {\n    println(\"${K}\")\n    let mut K = 1\n    g(edit K)\n    println(\"${K}\")\n}\n").unwrap();
    for engine in ["walker", "resolved"] {
        assert_eq!(
            printed(interpreted(&p, engine)).as_deref(),
            Ok("4\n11"),
            "{engine}"
        );
    }
}

/// The reports whose parameter is changed and given away: refused by every engine; `.out` is the program after `wj fix`.
#[test]
fn the_reports_that_give_a_changed_number_away_are_refused_and_fixed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/written_params/moved");
    let mut programs: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wj")).collect();
    programs.sort();
    assert_eq!(programs.len(), 6, "{programs:?}");
    let mut bad = Vec::new();
    for original in &programs {
        let scratch = Scratch::new("written_params_reports");
        let p = scratch.join("m.wj");
        std::fs::copy(original, &p).unwrap();
        for (engine, o) in [("walker", interpreted(&p, "walker")), ("resolved", interpreted(&p, "resolved")), ("compiled", built(&p, &scratch.join("out0")))] {
            if o.status.success() || !text(&o).contains("WJ0211") {
                bad.push(format!("{} {engine} is not refused: {}", original.display(), text(&o)));
            }
        }
        Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
        let want = std::fs::read_to_string(original.with_extension("out")).unwrap();
        for (engine, got) in every_engine(&p, &scratch) {
            if got.as_deref() != Ok(want.trim_end()) {
                bad.push(format!("{} {engine} after the fix: {got:?}", original.display()));
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const HELPERS: &str = "struct B { s: string }\nstruct C { n: int, t: string }\nfn keep(s: string) -> B { B { s: s } }\nfn look(s: string) -> int { s.len() }\nfn bang(edit s: string) { s.push_str(\"?\") }\nstruct N { n: int }\nenum E { V(int), W }\nfn seen(n: int) -> int { n + 100 }\nfn hand_on(n: int) -> N { keep_n(n) }\nfn keep_n(n: int) -> N { N { n: n } }\nfn id<T>(x: T) -> T { x }\nstruct W(string)\nfn same(n: int) -> int { n }\nfn hold(n: int, edit o: Vec<int>) { o.push(n) }\n";

/// Changed and moved out: `(function, call)` of `a: string`, `v: Vec<int>` or `c: C`, all `let mut` in `main`.
const MOVED: &[(&str, &str, &str)] = &[
    ("returned", "fn f(s: string) -> string {\n    s.push_str(\"!\")\n    s\n}", "let r = f(a)"),
    ("returned_early", "fn f(s: string) -> string {\n    s = s + \"!\"\n    return s\n}", "let r = f(a)"),
    ("branch", "fn f(s: string) -> string {\n    s.push_str(\"!\")\n    if s.len() > 9 {\n        \"long\"\n    } else {\n        s\n    }\n}", "let r = f(a)"),
    ("bound", "fn f(s: string) {\n    s.push_str(\"!\")\n    let t = s\n    println(t)\n}", "f(a)"),
    ("assigned", "fn f(s: string) {\n    let mut t = \"\"\n    s.push_str(\"!\")\n    t = s\n    println(t)\n}", "f(a)"),
    ("tuple_struct", "fn f(s: string) -> W {\n    s.push_str(\"!\")\n    W(s)\n}", "let r = f(a)"),
    ("n_then", "fn f(n: int) -> int {\n    n += 1\n    if n < 100 {\n        n\n    } else {\n        0\n    }\n}", "let r = f(n)"),
    ("n_generic", "fn f(n: int) {\n    n += 1\n    println(\"${id(n)}\")\n}", "f(n)"),
    ("some", "fn f(s: string) -> Option<string> {\n    s.push_str(\"!\")\n    Some(s)\n}", "let r = f(a)"),
    ("field", "fn f(s: string) -> B {\n    s.push_str(\"!\")\n    B { s: s }\n}", "let r = f(a)"),
    ("list", "fn f(s: string) -> Vec<string> {\n    s.push_str(\"!\")\n    [s]\n}", "let r = f(a)"),
    ("pushed", "fn f(s: string, out: Vec<string>) {\n    s.push_str(\"!\")\n    out.push(s)\n}", "let mut o: Vec<string> = Vec::new()\n    f(a, o)"),
    ("callee", "fn f(s: string) -> B {\n    s.push_str(\"!\")\n    keep(s)\n}", "let r = f(a)"),
    ("method", "impl C {\n    fn f(self, s: string) -> string {\n        s.push_str(\"!\")\n        s\n    }\n}", "let r = c.f(a)"),
    ("vec", "fn f(v: Vec<int>) -> Vec<int> {\n    v.push(1)\n    v\n}", "let r = f(v)"),
    ("record", "fn f(c: C) -> C {\n    c.n += 1\n    c\n}", "let r = f(c)"),
    ("two", "fn f(s: string, v: Vec<int>) -> (string, Vec<int>) {\n    s.push_str(\"!\")\n    v.push(1)\n    (s, v)\n}", "let r = f(a, v)"),
    ("n_returned", "fn f(n: int) -> int {\n    n += 1\n    n\n}", "let r = f(n)"),
    ("n_returned_first", "fn f(n: int) -> int {\n    if n > 5 {\n        return n\n    }\n    n += 1\n    0\n}", "let r = f(n)"),
    ("n_branch", "fn f(n: int) -> int {\n    n = n * 3\n    if n > 100 {\n        0\n    } else {\n        n\n    }\n}", "let r = f(n)"),
    ("n_arm", "fn f(n: int) -> int {\n    n += 1\n    match n > 1 {\n        true => n,\n        false => 0,\n    }\n}", "let r = f(n)"),
    ("n_bool", "fn f(b: bool) -> bool {\n    b = !b\n    b\n}", "let r = f(b)"),
    ("n_float", "fn f(x: f64) -> f64 {\n    x += 1.0\n    x\n}", "let r = f(x)"),
    ("n_some", "fn f(n: int) -> Option<int> {\n    n += 1\n    Some(n)\n}", "let r = f(n)"),
    ("n_struct", "fn f(n: int) -> N {\n    n += 1\n    N { n: n }\n}", "let r = f(n)"),
    ("n_enum", "fn f(n: int) -> E {\n    n += 1\n    E::V(n)\n}", "let r = f(n)"),
    ("n_tuple", "fn f(n: int) -> (int, int) {\n    n += 1\n    (n, 1)\n}", "let r = f(n)"),
    ("n_list", "fn f(n: int) -> Vec<int> {\n    n += 1\n    [n]\n}", "let r = f(n)"),
    ("n_pushed", "fn f(n: int, o: Vec<int>) {\n    n += 1\n    o.push(n)\n}", "let mut o: Vec<int> = Vec::new()\n    f(n, o)"),
    ("n_field", "fn f(n: int, d: N) {\n    n += 1\n    d.n = n\n}", "let mut d = N { n: 0 }\n    f(n, d)"),
    ("n_element", "fn f(n: int, o: Vec<int>) {\n    n += 1\n    o[0] = n\n}", "let mut o = [0]\n    f(n, o)"),
    ("n_closure", "fn f(n: int) -> int {\n    n += 1\n    let g = |k: int| k + n\n    g(1)\n}", "let r = f(n)"),
    ("n_keeper", "fn f(n: int) -> N {\n    n += 1\n    keep_n(n)\n}", "let r = f(n)"),
    ("n_keeper_of_keeper", "fn f(n: int) {\n    n += 1\n    println(\"${hand_on(n).n}\")\n}", "f(n)"),
    ("n_holder", "fn f(n: int, o: Vec<int>) {\n    n += 1\n    hold(n, o)\n}", "let mut o: Vec<int> = Vec::new()\n    f(n, o)"),
    ("n_returner", "fn f(n: int) {\n    n += 1\n    println(\"${same(n)}\")\n}", "f(n)"),
    ("n_method", "impl N {\n    fn f(self, n: int) -> int {\n        n += self.n\n        n\n    }\n}", "let d = N { n: 3 }\n    let r = d.f(n)"),
    ("n_fallback", "fn f(n: int, o: Option<int>) {\n    n += 1\n    println(\"${o.unwrap_or(n)}\")\n}", "f(n, None)"),
    ("one_line", "fn f(s: string) -> string { s.push_str(\"!\"); s }", "let r = f(a)"),
];

fn program(function: &str, call: &str) -> String {
    format!("{HELPERS}{function}\nfn main() {{\n    let mut a = \"a\"\n    let mut v = [1]\n    let mut c = C {{ n: 1, t: \"t\" }}\n    let mut n = 1\n    let mut b = true\n    let mut x = 1.5\n    {call}\n    println(\"${{a}} ${{v.len()}} ${{c.n}} ${{c.t}} ${{look(a)}} ${{n}} ${{b}} ${{x}}\")\n    bang(edit a)\n    v.push(2)\n    c.n += 5\n    n += 1\n    b = !b\n    x += 1.0\n}}\n")
}

fn every_engine(p: &Path, scratch: &Scratch) -> [(&'static str, Result<String, String>); 3] {
    [("walker", printed(interpreted(p, "walker"))), ("resolved", printed(interpreted(p, "resolved"))), ("compiled", compiled(p, scratch))]
}

/// A parameter that is changed and moved out is refused by every engine with one code, and the fix is a local copy
/// that leaves the caller's variable alone on every engine.
#[test]
fn a_parameter_changed_and_moved_out_is_refused_and_fixed_by_a_local_copy() {
    let mut bad = Vec::new();
    for (name, function, call) in MOVED {
        let scratch = Scratch::new("written_params_moved");
        let p = scratch.join("m.wj");
        std::fs::write(&p, program(function, call)).unwrap();
        for (engine, o) in [
            ("walker", interpreted(&p, "walker")),
            ("resolved", interpreted(&p, "resolved")),
            ("compiled", built(&p, &scratch.join("out0"))),
        ] {
            let all = text(&o);
            if o.status.success() || !all.contains("WJ0211") || !all.contains("let mut") {
                bad.push(format!("{name} {engine} is not refused: {all}"));
            }
        }
        let fix = Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
        let fixed = std::fs::read_to_string(&p).unwrap();
        if !["s", "v", "c", "n", "b", "x"].iter().any(|p| fixed.contains(&format!("let mut {p} = {p}\n"))) || fixed.contains("(mut ") {
            bad.push(format!("{name}: {}\n{fixed}", text(&fix)));
        }
        for (engine, got) in every_engine(&p, &scratch) {
            let got = got.map(|g| g.lines().last().unwrap_or("").to_string());
            if got.as_deref() != Ok("a 1 1 t 1 1 true 1.5") {
                bad.push(format!("{name} {engine} after the fix: {got:?}\n{fixed}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// `text` with every parameter of `fn f(..)` and every argument of the call of `f` marked `edit`, but for the receiver
/// and an option.
fn marked(text: &str) -> String {
    let Some(at) = text.find("f(") else {
        return text.to_string();
    };
    let end = at + text[at..].find(')').unwrap();
    let items = text[at + 2..end].split(", ").map(|p| {
        if p == "self" || p == "None" || p.contains("Option") {
            p.to_string()
        } else {
            format!("edit {p}")
        }
    });
    format!(
        "{}{}{}",
        &text[..at + 2],
        items.collect::<Vec<_>>().join(", "),
        &text[end..]
    )
}

fn wj(args: &[&str], p: &Path) -> Output {
    Command::new(WJ)
        .args(args)
        .arg(p)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// `wj fix` and `wj check --fix` on `p` (a file, or a folder with `files` in it) leave every file byte for byte as it is.
/// `wj fix` still succeeds, applies nothing, and names each refused parameter with the rewrite it suggests.
fn no_fix_touches(p: &Path, files: &[PathBuf]) -> Result<(), String> {
    let bytes = || {
        files
            .iter()
            .map(|f| std::fs::read(f).unwrap())
            .collect::<Vec<_>>()
    };
    let before = bytes();
    let unchanged = |by: &str| {
        let after = bytes();
        if after == before {
            return Ok(());
        }
        let after: Vec<_> = after.iter().map(|b| String::from_utf8_lossy(b)).collect();
        Err(format!(
            "{by} changed the files to\n{}",
            after.join("\n---\n")
        ))
    };
    let fix = wj(&["fix"], p);
    unchanged("`wj fix`")?;
    let said = text(&fix);
    if !fix.status.success()
        || !said.contains("0 rewrite(s)")
        || !said.contains(
            "(WJ0211, needs a manual migration; suggested, not applied: work on a local copy of `",
        )
    {
        return Err(format!("`wj fix` says: {said}"));
    }
    let checked = wj(&["fix", "--check"], p);
    if !checked.status.success() {
        return Err(format!("`wj fix --check` fails: {}", text(&checked)));
    }
    if wj(&["check", "--fix"], p).status.success() {
        return Err("`wj check --fix` accepts the program".to_string());
    }
    unchanged("`wj check --fix`")
}

/// Write into `file` the rewrite that `wj check --json` suggests for it: the edits of its one WJ0211 fix, which must not
/// be offered as one a tool may apply.
fn apply_the_suggestion(checked: &Path, file: &Path) {
    let o = wj(&["check", "--json"], checked);
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let fixes: Vec<&serde_json::Value> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "WJ0211")
        .flat_map(|d| d["fixes"].as_array().into_iter().flatten())
        .collect();
    assert_eq!(fixes.len(), 1, "{report}");
    assert_eq!(fixes[0]["applicability"], "maybe_incorrect", "{report}");
    let mut source = std::fs::read_to_string(file).unwrap();
    let mut edits: Vec<(usize, usize, &str)> = fixes[0]["edits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let at = |k: &str| e[k].as_u64().unwrap() as usize;
            assert!(
                Path::new(e["file"].as_str().unwrap()).file_name() == file.file_name(),
                "{e}"
            );
            (
                at("byte_start"),
                at("byte_end"),
                e["replacement"].as_str().unwrap(),
            )
        })
        .collect();
    edits.sort();
    for (start, end, replacement) in edits.into_iter().rev() {
        source.replace_range(start..end, replacement);
    }
    std::fs::write(file, source).unwrap();
}

/// `text` with the rewrites that other rules of `wj fix` make in these programs already made, so that any change left is
/// the one of WJ0211.
fn settled(text: &str) -> String {
    [
        ("    return s\n}", "    s\n}"),
        ("Option<string>", "string?"),
        ("Option<int>", "int?"),
        ("hold(n, o)", "hold(n, edit o)"),
    ]
    .iter()
    .fold(text.to_string(), |t, (from, to)| t.replace(from, to))
}

/// The same programs with `edit` written on the parameter and at the call: refused with the same code and left alone by
/// every fix, because the rewrite stops the caller's variable from changing. The suggested rewrite is right all the same:
/// applied by hand (`wj fix` then drops the markers the calls no longer need), the program is the one the unmarked form
/// becomes, which the test above runs on every engine.
#[test]
fn an_edit_parameter_changed_and_moved_out_is_refused_and_left_for_its_author() {
    let mut bad = Vec::new();
    for (name, function, call) in MOVED {
        let scratch = Scratch::new("written_params_moved_edit");
        let source = settled(&program(&marked(function), &marked(call)));
        assert!(
            source.contains("f(edit ") || source.contains("f(self, edit "),
            "{name}\n{source}"
        );
        let edit = scratch.join("edit.wj");
        std::fs::write(&edit, &source).unwrap();
        let before = text(&wj(&["check"], &edit));
        if !before.contains("error[WJ0211]")
            || !before.contains("drop `edit` and make `let mut")
            || !before.contains("suggested, not applied by `wj fix`")
            || !before.contains("fix (suggested): work on a local copy")
        {
            bad.push(format!("{name} is not refused with a suggestion: {before}"));
        }
        if let Err(e) = no_fix_touches(&edit, std::slice::from_ref(&edit)) {
            bad.push(format!("{name}: {e}"));
            continue;
        }
        apply_the_suggestion(&edit, &edit);
        let plain = scratch.join("plain.wj");
        std::fs::write(&plain, program(function, call)).unwrap();
        for p in [&edit, &plain] {
            let fix = wj(&["fix"], p);
            assert!(fix.status.success(), "{name}: {}", text(&fix));
        }
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        if read(&edit) != read(&plain) {
            bad.push(format!(
                "{name}: the suggestion makes\n{}\nand the unmarked form becomes\n{}",
                read(&edit),
                read(&plain)
            ));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// One marked parameter makes the whole rewrite a suggestion: `t` alone would be fixed, `s` is the caller's variable.
#[test]
fn a_marked_and_an_unmarked_parameter_are_left_together() {
    let scratch = Scratch::new("written_params_mixed_edit");
    let p = scratch.join("m.wj");
    std::fs::write(&p, "fn both(edit s: string, t: string) -> (string, string) {\n    s.push_str(\"!\")\n    t.push_str(\"?\")\n    (s, t)\n}\nfn main() {\n    let mut a = \"a\"\n    let b = \"b\"\n    let r = both(edit a, b)\n    println(\"${r.0} ${r.1} ${a} ${b}\")\n}\n").unwrap();
    let before = text(&wj(&["check"], &p));
    assert_eq!(
        before.matches("suggested, not applied by `wj fix`").count(),
        2,
        "{before}"
    );
    assert!(!before.contains("`wj fix` adds"), "{before}");
    no_fix_touches(&p, std::slice::from_ref(&p)).unwrap();
    apply_the_suggestion(&p, &p);
    assert!(wj(&["fix"], &p).status.success());
    for (engine, got) in every_engine(&p, &scratch) {
        assert_eq!(got.as_deref(), Ok("a! b? a b"), "{engine}");
    }
}

/// Where a trait or a function type declares the parameter `edit` too, the suggestion keeps the marker and only adds the
/// copy. No fix applies it; applied by hand, the program checks and prints the same on every engine.
#[test]
fn an_edit_parameter_something_else_declares_keeps_its_marker() {
    let programs = [
        ("trait", "trait Loud {\n    fn say(&self, edit s: string) -> string\n}\nstruct D { n: int }\nimpl Loud for D {\n    fn say(self, edit s: string) -> string {\n        s.push_str(\"!\")\n        s\n    }\n}\nfn main() {\n    let d = D { n: 1 }\n    let mut a = \"hi\"\n    println(d.say(edit a))\n    println(\"${a} ${d.n}\")\n}\n", "which the trait's method declares too", "hi!\nhi 1"),
        ("value", "fn exclaim(edit s: string) -> string {\n    s.push_str(\"!\")\n    s\n}\nfn apply(f: fn(edit string) -> string, edit v: string) -> string {\n    f(edit v)\n}\nfn main() {\n    let mut a = \"hi\"\n    println(apply(exclaim, edit a))\n    println(exclaim(edit a))\n    println(a)\n}\n", "because the function is also used as a value", "hi!\nhi!\nhi"),
    ];
    for (name, source, note, want) in programs {
        let scratch = Scratch::new("written_params_keeps_edit");
        let p = scratch.join("m.wj");
        std::fs::write(&p, source).unwrap();
        let before = text(&wj(&["check"], &p));
        assert!(
            before.contains("error[WJ0211]")
                && before.contains(note)
                && before.contains("suggested, not applied by `wj fix`"),
            "{name}: {before}"
        );
        no_fix_touches(&p, std::slice::from_ref(&p)).unwrap_or_else(|e| panic!("{name}: {e}"));
        apply_the_suggestion(&p, &p);
        let fixed = std::fs::read_to_string(&p).unwrap();
        assert_eq!(
            fixed.matches("let mut s = s\n").count(),
            1,
            "{name}\n{fixed}"
        );
        assert_eq!(
            fixed.matches("edit ").count(),
            source.matches("edit ").count(),
            "{name}\n{fixed}"
        );
        for (engine, got) in every_engine(&p, &scratch) {
            assert_eq!(got.as_deref(), Ok(want), "{name} {engine}\n{fixed}");
        }
    }
}

/// A refused function in one file and its calls in another: no fix touches either file. Once the author takes the
/// suggestion, `wj fix` drops the marker of every call, also through a renamed import.
#[test]
fn the_calls_of_a_refused_function_keep_their_marker_until_its_author_drops_it() {
    let scratch = Scratch::new("written_params_two_files");
    let (words, main) = (scratch.join("words.wj"), scratch.join("main.wj"));
    std::fs::write(
        &words,
        "pub fn exclaim(edit s: string) -> string {\n    s.push_str(\"!\")\n    s\n}\n",
    )
    .unwrap();
    std::fs::write(&main, "mod words\nuse words::exclaim\nuse words::exclaim as shout\n\nfn main() {\n    let mut a = \"hi\"\n    println(exclaim(edit a))\n    println(shout(edit a))\n    println(a)\n}\n").unwrap();
    let program = scratch.join("");
    no_fix_touches(&program, &[words.clone(), main.clone()]).unwrap();

    apply_the_suggestion(&program, &words);
    let fix = wj(&["fix"], &program);
    assert!(fix.status.success(), "{}", text(&fix));
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    assert!(
        !read(&words).contains("edit") && !read(&main).contains("edit"),
        "{}\n{}",
        read(&words),
        read(&main)
    );
    assert_eq!(
        printed(interpreted(&main, "resolved")).unwrap().trim_end(),
        "hi!\nhi!\nhi"
    );
}

/// Read, changed, passed to a reader or a changer, or copied first: allowed, and the same everywhere.
#[test]
fn a_changed_parameter_that_stays_is_allowed() {
    let mut bad = Vec::new();
    for (name, function, call, want) in [
        ("read_callee", "fn f(edit s: string) -> int {\n    s.push_str(\"!\")\n    look(s)\n}", "let r = f(edit a)", "a! 1 1 t 2 1 true 1.5"),
        ("change_callee", "fn f(edit s: string) {\n    s.push_str(\"!\")\n    bang(edit s)\n}", "f(edit a)", "a!? 1 1 t 3 1 true 1.5"),
        ("change_callee_only", "fn f(edit s: string) {\n    bang(edit s)\n}", "f(edit a)", "a? 1 1 t 2 1 true 1.5"),
        ("change_method", "impl C {\n    fn mark(self, edit s: string) {\n        s.push_str(\"#\")\n    }\n    fn own(edit s: string) {\n        s.push_str(\"+\")\n    }\n    fn f(self, edit s: string) {\n        s.push_str(\"!\")\n        self.mark(edit s)\n        C.own(edit s)\n    }\n}", "c.f(edit a)", "a!#+ 1 1 t 4 1 true 1.5"),
        ("change_recursive", "struct Tree { v: Vec<int> }\nfn grow(edit t: Tree, k: int) {\n    if k <= 0 {\n        return\n    }\n    t.v.push(k)\n    grow(edit t, k - 1)\n}\nfn fwd(edit t: Tree, k: int) {\n    grow(edit t, k)\n}\nfn f(edit t: Tree, edit n: int) {\n    t.v.push(0)\n    fwd(edit t, 3)\n    n += t.v.len() as int\n}", "let mut t = Tree { v: [] }\n    f(edit t, edit n)", "a 1 1 t 1 5 true 1.5"),
        ("change_forwarded", "struct Tree { v: Vec<int> }\nfn fwd(edit t: Tree, k: int) {\n    t.v.push(9)\n    grow(edit t, k)\n}\nfn grow(edit t: Tree, k: int) {\n    if k <= 0 {\n        return\n    }\n    t.v.push(k)\n    grow(edit t, k - 1)\n}\nfn f(edit t: Tree, edit n: int) {\n    t.v.push(0)\n    fwd(edit t, 3)\n    n += t.v.len() as int\n}\nfn own(b: B) -> B {\n    b\n}", "let mut t = Tree { v: [] }\n    f(edit t, edit n)", "a 1 1 t 1 6 true 1.5"),
        ("change_forwarded_then", "struct Tree { v: Vec<int> }\nfn fwd(edit t: Tree, k: int) {\n    t.v.push(9)\n    if k > 5 {\n        fwd(edit t, k - 1)\n    }\n    grow(edit t, k)\n}\nfn grow(edit t: Tree, k: int) {\n    if k <= 0 {\n        return\n    }\n    t.v.push(k)\n    grow(edit t, k - 1)\n}\nfn f(edit t: Tree, edit n: int) {\n    t.v.push(0)\n    fwd(edit t, 3)\n    n += t.v.len() as int\n}\nfn own(b: B) -> B {\n    b\n}", "let mut t = Tree { v: [] }\n    f(edit t, edit n)", "a 1 1 t 1 6 true 1.5"),
        ("passed_again", "impl C {\n    fn mark(self, edit s: string) {\n        s.push_str(\"#\")\n    }\n    fn f(self, edit s: string) {\n        s.push_str(\"!\")\n        self.mark(edit s)\n        g(edit s)\n        bang(edit s)\n        bang(edit s)\n    }\n}\nfn g(edit s: string) {\n    s = s + \"x\"\n    bang(edit s)\n    if s.len() > 0 {\n        bang(edit s)\n    }\n}", "c.f(edit a)", "a!#x???? 1 1 t 8 1 true 1.5"),
        ("read_closure", "fn f(edit s: string) -> int {\n    s.push_str(\"!\")\n    let g = |k: int| k + s.len() as int\n    g(1)\n}", "let r = f(edit a)", "a! 1 1 t 2 1 true 1.5"),
        ("map_key", "use std::collections::HashMap\nfn f(edit s: string, m: HashMap<string, int>) -> bool {\n    s.push_str(\"!\")\n    m.contains_key(s)\n}", "let m: HashMap<string, int> = HashMap::new()\n    let r = f(edit a, m)", "a! 1 1 t 2 1 true 1.5"),
        ("n_forwarded", "fn f(edit n: int) {\n    bump(edit n)\n    let t = n * 2\n}\nfn bump(edit n: int) { n += 10 }", "f(edit n)", "a 1 1 t 1 11 true 1.5"),
        ("n_forwarded_first", "fn bump(edit n: int) { n += 10 }\nfn f(edit n: int) {\n    if seen(n) > 0 {\n        bump(edit n)\n    }\n}", "f(edit n)", "a 1 1 t 1 11 true 1.5"),
        ("n_forwarded_twice", "fn f(edit n: int) {\n    g(edit n)\n}\nfn g(edit n: int) {\n    bump(edit n)\n}\nfn bump(edit n: int) { n += 10 }", "f(edit n)", "a 1 1 t 1 11 true 1.5"),
        ("n_forwarded_round", "fn f(edit n: int) {\n    if n < 10 {\n        g(edit n)\n    }\n}\nfn g(edit n: int) {\n    n += 3\n    f(edit n)\n}", "f(edit n)", "a 1 1 t 1 10 true 1.5"),
        ("n_forwarded_method", "impl C {\n    fn b(self, edit n: int) {\n        n += self.n\n    }\n    fn g(self, edit n: int) {\n        self.b(edit n)\n        let t = n * 2\n    }\n}\nfn f(edit n: int, c: C) {\n    c.g(edit n)\n    c.b(edit n)\n}", "f(edit n, c)", "a 1 1 t 1 3 true 1.5"),
        ("n_forwarded_homonym", "impl C {\n    fn b(self, edit n: int) {\n        n += self.n\n    }\n}\nimpl N {\n    fn b(self, n: int) -> int {\n        n + self.n\n    }\n}\nfn f(edit n: int, c: C) {\n    c.b(edit n)\n}\nfn h(n: int, d: N) -> int {\n    d.b(n)\n}", "f(edit n, c)\n    let r = h(n, N { n: 5 })", "a 1 1 t 1 2 true 1.5"),
        ("forwarded_method", "impl C {\n    fn b(self, edit s: string) {\n        s.push_str(\"#\")\n    }\n}\nfn f(edit s: string, c: C) {\n    c.b(edit s)\n}", "f(edit a, c)", "a# 1 1 t 2 1 true 1.5"),
        ("local_copy", "fn f(s: string) -> string {\n    let mut s = s\n    s.push_str(\"!\")\n    s\n}", "let r = f(a)", "a 1 1 t 1 1 true 1.5"),
        ("cloned_out", "fn f(edit s: string) -> string {\n    s.push_str(\"!\")\n    s.clone()\n}", "let r = f(edit a)", "a! 1 1 t 2 1 true 1.5"),
        ("only_returned", "fn f(s: string) -> string {\n    s\n}", "let r = f(a)", "a 1 1 t 1 1 true 1.5"),
        ("compared", "fn f(edit s: string) -> bool {\n    s.push_str(\"!\")\n    s == \"a!\"\n}", "let r = f(edit a)", "a! 1 1 t 2 1 true 1.5"),
        ("n_copied", "fn f(n: int) -> int {\n    let mut n = n\n    n += 1\n    n\n}", "let r = f(n)", "a 1 1 t 1 1 true 1.5"),
        ("n_computed", "fn f(edit n: int) -> int {\n    n += 1\n    n * 2\n}", "let r = f(edit n)", "a 1 1 t 1 2 true 1.5"),
        ("reader_of_a_field", "fn rd(q: C) -> int { q.n }\nfn f(edit c: C) -> int {\n    c.n += 1\n    rd(c)\n}", "let r = f(edit c)", "a 1 2 t 1 1 true 1.5"),
        ("reader_of_a_text_field", "fn rd(q: C) -> string { q.t }\nfn f(edit c: C) -> string {\n    c.t.push_str(\"!\")\n    rd(c)\n}", "let r = f(edit c)", "a 1 1 t! 1 1 true 1.5"),
        ("reader_and_changer", "fn put(edit p: C, q: C) { p.n += q.n }\nfn f(edit c: C) {\n    put(edit c, c)\n}", "f(edit c)", "a 1 2 t 1 1 true 1.5"),
        ("n_reader", "fn f(edit n: int) -> int {\n    n += 1\n    seen(n)\n}", "let r = f(edit n)", "a 1 1 t 1 2 true 1.5"),
        ("n_local", "fn f(edit n: int) -> int {\n    n += 1\n    let t = n\n    t * 2\n}", "let r = f(edit n)", "a 1 1 t 1 2 true 1.5"),
        ("n_truncate", "fn f(edit n: int, edit o: Vec<int>) {\n    n += 1\n    o.truncate(n as usize)\n}", "let mut o = [1, 2, 3]\n    f(edit n, edit o)", "a 1 1 t 1 2 true 1.5"),
        ("n_usize", "fn f(k: usize, edit o: Vec<int>) {\n    let mut k = k\n    k += 1\n    o.truncate(k)\n}", "let mut o = [1, 2, 3]\n    f(1, edit o)", "a 1 1 t 1 1 true 1.5"),
        ("n_operand", "fn f(edit n: int) -> int {\n    n += 1\n    9.min(n)\n}", "let r = f(edit n)", "a 1 1 t 1 2 true 1.5"),
        ("n_only_returned", "fn f(n: int) -> int {\n    n\n}", "let r = f(n)", "a 1 1 t 1 1 true 1.5"),
        ("n_changed_by_callee", "fn bump(edit n: int) { n += 10 }\nfn f(edit n: int) {\n    n += 1\n    bump(edit n)\n}", "f(edit n)", "a 1 1 t 1 12 true 1.5"),
        ("n_shadowed_tail", "fn f(edit n: int, o: int?) -> int {\n    n += 1\n    match o {\n        Some(n) => n,\n        None => 0,\n    }\n}", "let r = f(edit n, None)", "a 1 1 t 1 2 true 1.5"),
        ("shadowed_tail", "fn f(edit s: string, o: string?) -> string {\n    s.push_str(\"!\")\n    match o {\n        Some(s) => s,\n        None => \"none\",\n    }\n}", "let r = f(edit a, None)", "a! 1 1 t 2 1 true 1.5"),
    ] {
        let scratch = Scratch::new("written_params_stays");
        let p = scratch.join("m.wj");
        std::fs::write(&p, program(function, call)).unwrap();
        for (engine, got) in every_engine(&p, &scratch) {
            if got.as_deref() != Ok(want) {
                bad.push(format!("{name} {engine}: {got:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// The local copy `wj fix` adds leaves the caller's variable alone, so a call of a refused function is no change of it:
/// nothing asks for `mut` there.
#[test]
fn a_call_of_a_refused_function_is_not_also_reported() {
    let scratch = Scratch::new("written_params_once");
    let p = scratch.join("m.wj");
    for callee in ["fn f(m: N, n: int) -> int {\n    n += 1\n    n + m.n\n    n\n}", "impl N {\n    fn f(self, n: int) -> int {\n        n += self.n\n        n\n    }\n}", "fn f(m: N, n: int) -> int {\n    n += 1\n    let mut o: Vec<int> = Vec::new()\n    o.push(n)\n    o[0] + m.n - 3\n}", "impl N {\n    fn f(self, n: int) -> int {\n        n += self.n\n        let mut o: Vec<int> = Vec::new()\n        o.push(n)\n        o[0]\n    }\n}"] {
        let call = if callee.starts_with("impl") { "d.f(k)" } else { "f(d, k)" };
        std::fs::write(&p, format!("struct N {{ n: int }}\n{callee}\nfn main() {{\n    let d = N {{ n: 3 }}\n    let k = 1\n    println(\"${{{call}}} ${{k}}\")\n}}\n")).unwrap();
        let o = Command::new(WJ).arg("check").arg(&p).stdin(Stdio::null()).output().unwrap();
        let all = text(&o);
        assert!(all.contains("error[WJ0211]") && !all.contains("WJ0051"), "{all}");
        assert!(Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap().status.success());
        for (engine, got) in every_engine(&p, &scratch) {
            let want = if callee.starts_with("impl") { "4 1" } else { "2 1" };
            assert_eq!(got.unwrap().trim_end(), want, "{engine}");
        }
    }
}
