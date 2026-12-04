//! `min`, `max`, `cmp`, `partial_cmp`, `lt`/`le`/`gt`/`ge` and `Iterator::min/max` exist on a value exactly when
//! its type declares them, on every engine. Numbers have them built in; a user struct or enum has them when it
//! declares `Ord` / `PartialOrd` (`@derive(..)` or an `impl` block) or defines the method itself; a type parameter
//! has them when its bounds provide them. Historical miss: `lo.min(v)` on a struct without `Ord` passed `wj check`,
//! both interpreters returned a whole struct (a structural compare), and the compiled build refused it.
//!
//! Two layers, each judged on its own:
//! - `wj check` (which also gates `wj run`) reports the call with the code, type and method, at the call's span;
//! - the interpreters (walker and resolved, run without the check gate) refuse the same call at runtime with the
//!   same wording, for programs whose types the checker cannot see.

use std::path::Path;
use windjammer::check::check_sources;

/// `(code, message, line, column)` of each error `wj check` reports.
fn check_errors(src: &str) -> Vec<(String, String, usize, usize)> {
    check_sources(Path::new("."), &[("main.wj".to_string(), src.to_string())])
        .into_iter()
        .filter(|d| d.is_error() && d.code.starts_with("WJ"))
        .map(|d| {
            let (l, c) = d
                .primary_span
                .as_ref()
                .map(|s| (s.line_start, s.col_start))
                .unwrap_or((0, 0));
            (d.code.clone(), d.message.clone(), l, c)
        })
        .collect()
}

/// Run on one engine without the check gate: `Ok(stdout)` or `Err(error text)`.
fn interpret(src: &str, resolved: bool) -> Result<String, String> {
    let tokens = windjammer::lexer::Lexer::new(src).tokenize_with_locations();
    let program = windjammer::parser::Parser::new_with_source(tokens, "main.wj".into(), src.into())
        .parse()
        .map_err(|e| format!("parse: {e}"))?;
    let program: &'static _ = Box::leak(Box::new(program));
    let mut it = windjammer::interpreter::Interpreter::new_capturing();
    it.set_engine_resolved(resolved);
    match it.run(program) {
        Ok(_) => Ok(it.get_output()),
        Err(e) => Err(e),
    }
}

/// Both interpreters, without the check gate, give the same result.
fn both_engines(src: &str) -> Result<String, String> {
    let w = interpret(src, false);
    let r = interpret(src, true);
    assert_eq!(w, r, "walker and resolved disagree on:\n{src}");
    w
}

const V: &str = "struct V { x: int, y: int }\n";

/// `needle` locates the expected span on `line`: the diagnostic starts at its first character.
fn assert_check_refuses(src: &str, code: &str, message: &str, line: usize, needle: &str) {
    let text = src.lines().nth(line - 1).unwrap_or("");
    let col = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on line {line}: {text:?}"))
        + 1;
    let errs = check_errors(src);
    assert!(
        errs.iter()
            .any(|(c, m, l, k)| c == code && m == message && *l == line && *k == col),
        "expected {code} `{message}` at {line}:{col}, got {errs:?}\n{src}"
    );
}

fn assert_runtime_refuses(src: &str, needle: &str) {
    match both_engines(src) {
        Ok(out) => panic!(
            "the interpreters ran it (printed {out:?}); expected an error naming {needle:?}\n{src}"
        ),
        Err(e) => assert!(
            e.contains(needle),
            "expected an error containing {needle:?}, got {e:?}\n{src}"
        ),
    }
}

/// The repro shapes: loop, untyped and typed closure, direct call, for `min` and `max`. `wj check` names the type
/// and the method at the method's span.
#[test]
fn check_refuses_min_and_max_on_a_struct_without_ord() {
    for m in ["min", "max"] {
        let looped = format!("{V}fn main() {{\n    let vs = [V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }}]\n    let mut lo = vs[0]\n    for v in vs {{ lo = lo.{m}(v) }}\n    println(\"${{lo.x}}\")\n}}\n");
        assert_check_refuses(
            &looped,
            "WJ0015",
            &format!("no method `{m}` found for `V`"),
            5,
            m,
        );
        let closure = format!("{V}fn main() {{\n    let f = |a, b| a.{m}(b)\n    let r = f(V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n");
        assert_check_refuses(
            &closure,
            "WJ0015",
            &format!("no method `{m}` found for `V`"),
            3,
            m,
        );
        let typed = format!("{V}fn main() {{\n    let f = |a: V, b: V| a.{m}(b)\n    let r = f(V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n");
        assert_check_refuses(
            &typed,
            "WJ0015",
            &format!("no method `{m}` found for `V`"),
            3,
            m,
        );
        let direct = format!("{V}fn main() {{\n    let a = V {{ x: 2, y: 1 }}\n    let r = a.{m}(V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n");
        assert_check_refuses(
            &direct,
            "WJ0015",
            &format!("no method `{m}` found for `V`"),
            4,
            m,
        );
    }
}

/// The same on an enum without `Ord`, and for `cmp` (no longer assumed on every value).
#[test]
fn check_refuses_min_on_an_enum_and_cmp_on_a_struct_without_ord() {
    let e = "enum E { A, B }\nfn main() {\n    let es = [E::A, E::B]\n    let mut lo = es[0]\n    for e in es { lo = lo.min(e) }\n}\n";
    assert_check_refuses(e, "WJ0015", "no method `min` found for `E`", 5, "min(");
    let c = format!("{V}fn main() {{\n    let a = V {{ x: 2, y: 1 }}\n    let b = V {{ x: 1, y: 5 }}\n    let less = a.cmp(b) == std::cmp::Ordering::Less\n    println(\"${{less}}\")\n}}\n");
    assert_check_refuses(&c, "WJ0015", "no method `cmp` found for `V`", 5, "cmp(");
}

/// A generic function sees only its bounds: `T` without `Ord` has no `min` (whatever the arguments), and a call
/// that passes a struct without `Ord` for `T: Ord` breaks the bound (WJ0017), as in the compiled build.
#[test]
fn check_judges_type_parameters_by_their_bounds() {
    let nobound =
        "fn lo<T>(a: T, b: T) -> T { a.min(b) }\nfn main() { println(\"${lo(2, 3)}\") }\n";
    assert_check_refuses(
        nobound,
        "WJ0015",
        "no method `min` found for type parameter `T`",
        1,
        "min(",
    );
    let call = format!("{V}fn lo<T: Ord>(a: T, b: T) -> T {{ a.min(b) }}\nfn main() {{\n    let r = lo(V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n");
    assert_check_refuses(
        &call,
        "WJ0017",
        "trait bound not satisfied: `V: Ord`",
        4,
        "V {",
    );
    assert_eq!(check_errors(&call).len(), 1, "one report per call");
}

/// What declares the methods keeps them, on check and on both interpreters: numbers, `@derive(Ord)`, `impl Ord`
/// (its own `cmp` decides, not the fields), the type's own `min`, a trait that provides `min`, a bound `T: Ord`.
#[test]
fn declared_min_and_max_keep_working_on_every_engine() {
    let cases: &[(&str, String, &str)] = &[
        ("numbers", "fn main() {\n    let a = 3\n    println(\"${a.min(1)} ${a.max(7)} ${1.5.min(2.0)} ${[3, 1, 2].iter().min().unwrap()}\")\n}\n".into(), "1 7 1.5 1\n"),
        ("derive", "@derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)\nstruct V { x: int, y: int }\nfn main() {\n    let vs = [V { x: 2, y: 1 }, V { x: 1, y: 5 }]\n    let mut lo = vs[0].clone()\n    for v in vs { lo = lo.min(v) }\n    println(\"${lo.x} ${lo.y}\")\n}\n".into(), "1 5\n"),
        ("impl_ord", format!("{V}impl PartialEq for V {{ fn eq(self, o: V) -> bool {{ self.y == o.y }} }}\nimpl Eq for V {{}}\nimpl PartialOrd for V {{ fn partial_cmp(self, o: V) -> Option<std::cmp::Ordering> {{ Some(self.cmp(o)) }} }}\nimpl Ord for V {{ fn cmp(self, o: V) -> std::cmp::Ordering {{ self.y.cmp(o.y) }} }}\nfn main() {{\n    let a = V {{ x: 1, y: 9 }}\n    let b = V {{ x: 2, y: 3 }}\n    let r = a.min(b)\n    println(\"${{r.x}} ${{r.y}}\")\n}}\n"), "2 3\n"),
        ("own_min", format!("{V}impl V {{ fn min(self, o: V) -> V {{ if self.y < o.y {{ self }} else {{ o }} }} }}\nfn main() {{\n    let vs = [V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }}]\n    let mut lo = vs[1]\n    for v in vs {{ lo = lo.min(v) }}\n    println(\"${{lo.x}}\")\n}}\n"), "2\n"),
        ("trait_min", format!("trait Smallest {{ fn min(&self, o: Self) -> Self }}\n{V}impl Smallest for V {{ fn min(&self, o: V) -> V {{ if self.x < o.x {{ V {{ x: self.x, y: self.y }} }} else {{ o }} }} }}\nfn lo<T: Smallest>(a: T, b: T) -> T {{ a.min(b) }}\nfn main() {{\n    let r = lo(V {{ x: 1, y: 2 }}, V {{ x: 3, y: 4 }})\n    println(\"${{r.x}}\")\n}}\n"), "1\n"),
        ("bound_ord", "fn lo<T: Ord>(a: T, b: T) -> T { a.min(b) }\nfn main() { println(\"${lo(2, 3)} ${lo(\"b\", \"a\")}\") }\n".into(), "2 a\n"),
    ];
    for (name, src, want) in cases {
        let errs = check_errors(src);
        assert!(
            errs.is_empty(),
            "{name}: check refused a declared method: {errs:?}\n{src}"
        );
        assert_eq!(both_engines(src).as_deref(), Ok(*want), "{name}\n{src}");
    }
}

/// The interpreters refuse what the checker cannot type, with the same wording: a struct without `Ord` inside
/// an `Option`, a generic call, `cmp`/`lt`, and `Iterator::min/max` over values without `Ord` (floats included,
/// as `f64` has no `Ord`).
#[test]
fn interpreters_refuse_undeclared_ordering_at_runtime() {
    assert_runtime_refuses(&format!("{V}fn main() {{\n    let vs = [V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }}]\n    let mut lo = vs[0]\n    for v in vs {{ lo = lo.min(v) }}\n    println(\"${{lo.x}}\")\n}}\n"), "no method named `min` found for value of type `V`");
    assert_runtime_refuses(&format!("{V}fn main() {{\n    let f = |a, b| a.max(b)\n    let r = f(V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n"), "no method named `max` found for value of type `V`");
    assert_runtime_refuses(&format!("{V}fn main() {{\n    let a = Some(V {{ x: 2, y: 1 }})\n    let b = Some(V {{ x: 1, y: 5 }})\n    let r = a.min(b)\n    println(\"${{r.is_some()}}\")\n}}\n"), "no method named `min` found for value of type `Option<V>`");
    assert_runtime_refuses(&format!("{V}fn lo<T: Ord>(a: T, b: T) -> T {{ a.min(b) }}\nfn main() {{\n    let r = lo(V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }})\n    println(\"${{r.x}}\")\n}}\n"), "no method named `min` found for value of type `V`");
    assert_runtime_refuses(&format!("{V}fn main() {{\n    let a = V {{ x: 2, y: 1 }}\n    println(\"${{a.lt(V {{ x: 1, y: 5 }})}}\")\n}}\n"), "no method named `lt` found for value of type `V`");
    assert_runtime_refuses("enum E { A, B }\nfn main() {\n    let r = E::B.cmp(E::A)\n    println(\"${r == std::cmp::Ordering::Less}\")\n}\n", "no method named `cmp` found for value of type `E`");
    assert_runtime_refuses(&format!("{V}fn main() {{\n    let vs = [V {{ x: 2, y: 1 }}, V {{ x: 1, y: 5 }}]\n    let m = vs.iter().max()\n    println(\"${{m.is_some()}}\")\n}}\n"), "the trait bound `V: Ord` is not satisfied");
    assert_runtime_refuses("fn main() {\n    let xs = [1.5, 0.5]\n    let m = xs.iter().max()\n    println(\"${m.is_some()}\")\n}\n", "the trait bound `f64: Ord` is not satisfied");
}

/// The runtime wording is classified like the compiled build's: WJ0015 names the type and the method, WJ0017 the
/// bound with a fix that declares the trait.
#[test]
fn runtime_ordering_errors_have_codes() {
    let d = windjammer::error::runtime_text::classify("the trait bound `V: Ord` is not satisfied")
        .expect("classified");
    assert_eq!(d.code, "WJ0017", "{d:?}");
    assert!(
        d.message.contains("`V: Ord`")
            && d.help.contains("@derive(..)")
            && d.help.contains("impl Ord for V"),
        "{d:?}"
    );
    let m = windjammer::error::runtime_text::classify(
        "no method named `min` found for value of type `V`",
    )
    .expect("classified");
    assert_eq!(
        (m.code, m.message.as_str()),
        ("WJ0015", "`V` has no method `min`"),
        "{m:?}"
    );
}
