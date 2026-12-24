//! D187: an `if` without `else` or a loop body that ends with a value is WJ0003 (rustc E0308), a call's value included,
//! in `wj check` and in both engines, before anything runs. `let _ =`, `return` and `;` say what the value is for.

#[path = "common/scratch.rs"]
mod scratch;

fn wj(program: &str, tag: &str, args: &[&str]) -> (bool, String, String) {
    let dir = scratch::Scratch::new(tag);
    std::fs::write(dir.join("main.wj"), program).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .arg("main.wj")
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let after = std::fs::read_to_string(dir.join("main.wj")).unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)), after)
}

/// `body` is refused at `value` by `wj check` and by both engines, and nothing of it runs.
fn refused(tag: &str, body: &str, value: &str) {
    let program = program(body);
    let line = program[..program.find(value).expect("the value is in the program")].lines().count();
    for args in [&["check"][..], &["run", "--interpret"], &["run", "--compiled"]] {
        let (ok, text, _) = wj(&program, tag, args);
        assert!(!ok && text.contains("error[WJ0003]") && text.contains(&format!("main.wj:{line}:")), "{tag}: `wj {}` did not refuse `{value}`:\n{text}", args.join(" "));
        assert!(text.contains("nothing uses it") && text.contains(&format!("let _ = {}", value.split_whitespace().next().unwrap())), "{tag}:\n{text}");
        assert!(!text.contains("started"), "{tag}: the program ran:\n{text}");
    }
}

fn program(body: &str) -> String {
    format!(
        "fn next(n: int) -> int {{ n + 1 }}\n\nfn risky(n: int) -> Result<int, string> {{ if n > 9 {{ Err(\"big\") }} else {{ Ok(n) }} }}\n\nfn main() {{\n    println(\"started\")\n    let mut n = 1\n    let mut seen: HashMap<int, int> = HashMap::new()\n    let mut list = [1, 2, 3]\n{body}\n    println(\"${{n}} ${{seen.len()}} ${{list.len()}}\")\n}}\n"
    )
}

#[test]
fn an_if_without_else_does_not_end_with_a_value() {
    refused("if_match", "    if n == 1 {\n        match list.len() { 3 => 10, _ => 20 }\n    }", "match list.len()");
    refused("if_quotes", "    if \"a\".starts_with('\"') || \"b\".contains('{') { n = 2 }\n    if n == 1 {\n        list.pop()\n    }", "list.pop()");
    refused("if_call", "    if n == 1 {\n        next(n)\n    }", "next(n)\n    }");
    refused("if_insert", "    if n == 1 {\n        seen.insert(1, 1)\n    }", "seen.insert");
    refused("if_let", "    println(\"\")\n    if let Some(x) = list.pop() {\n        seen.insert(x, 1)\n    }", "seen.insert");
}

#[test]
fn a_loop_body_does_not_end_with_a_value() {
    refused("loop_match", "    loop {\n        n += 1\n        if n > 3 { break }\n        match n { 2 => \"a\", _ => \"b\" }\n    }", "match n {");
}

#[test]
fn a_while_body_does_not_end_with_a_value() {
    refused("while_call", "    while n < 3 {\n        n += 1\n        next(n)\n    }", "next(n)\n    }");
    refused("while_branch", "    while n < list.len() {\n        if n == 1 {\n            list.remove(n)\n        } else {\n            n += 1\n        }\n    }", "list.remove(n)");
    refused("while_let", "    while let Some(x) = list.pop() {\n        seen.insert(x, 1)\n    }", "seen.insert");
}

#[test]
fn a_for_body_does_not_end_with_a_value() {
    refused("for_insert", "    for i in 0..3 {\n        seen.insert(i, i)\n    }", "seen.insert");
    refused("for_result", "    for i in 0..3 {\n        risky(i)\n    }", "risky(i)");
}

#[test]
fn a_block_that_ends_with_nothing_or_says_so_runs() {
    let body = "    if n == 1 { list.push(4) }
    if n == 2 { println(\"two\") }
    for i in 0..2 { seen.insert(i, i); }
    for i in 2..4 { let _ = seen.insert(i, i) }
    while n < 3 { n = next(n) }
    if let Some(x) = list.pop() { println(\"${x}\") }
    if n == 3 {
        match list.len() {
            0 => println(\"none\"),
            1 => { let _ = next(1) }
            _ => {}
        }
    }
    let kind = if n == 3 { \"three\" } else { \"other\" }
    println(kind)";
    let (ok, text, _) = wj(&program(body), "fine", &["run", "--verify"]);
    assert!(ok && text.contains("3 4 3"), "{text}");
}

/// A `match` that ends a loop body with one arm that has a value and one that has none is reported once, at that arm.
#[test]
fn a_match_with_one_valued_arm_is_reported_once() {
    let program = program("    for i in 0..3 {\n        match i % 2 {\n            0 => seen.insert(i, i),\n            _ => println(\"odd\"),\n        }\n    }");
    let (ok, text, _) = wj(&program, "arm", &["check"]);
    assert!(!ok && text.contains("write `{ let _ = seen.insert(i, i) }`"), "{text}");
    assert_eq!(text.matches("error[WJ0003]").count(), 1, "{text}");
}

/// `wj fix` writes `let _ =` where that is the only reading. It leaves a value that `return` would also fit, and one
/// that can hold an error.
#[test]
fn wj_fix_discards_what_can_only_be_discarded() {
    let before = "fn pick(n: int) -> int {\n    if n == 1 { match n { 1 => 10, _ => 20 } }\n    n\n}\n\nfn risky(n: int) -> Result<int, string> { Ok(n) }\n\nfn main() {\n    let mut seen: HashMap<int, int> = HashMap::new()\n    for i in 0..3 {\n        // the last word\n        seen.insert(i, i) // kept\n    }\n    for i in 0..3 { risky(i) }\n    if seen.len() == 3 {\n        match seen.len() {\n            3 => pick(3),\n            _ => {}\n        }\n    }\n}\n";
    let after = before.replace("seen.insert(i, i) // kept", "let _ = seen.insert(i, i) // kept").replace("3 => pick(3),", "3 => { let _ = pick(3) },");
    let (_, text, fixed) = wj(before, "fix", &["fix"]);
    assert_eq!(fixed, after, "{text}");
    assert!(text.contains("main.wj:2: ") && text.contains("return match") && text.contains("main.wj:14: "), "{text}");
}
