#![cfg(not(any(
    feature = "parser_tests",
    feature = "analyzer_tests",
    feature = "codegen_tests",
    feature = "interpreter_tests",
    feature = "conformance_tests",
    feature = "integration_tests",
)))]

//! Ownership shapes from a downstream game's `logic/` compiled tests (repros in internal-docs/repros/sea-logic/).

#[path = "common/test_utils.rs"]
mod test_utils;

/// `v.skip(1)` on a collection iterates `v.iter().skip(1)`: the item is `&T`, so pushing it into a
/// `Vec<string>` copies it (rustc E0308 `expected String, found &String` in Sea's router).
#[test]
fn test_adapter_on_collection_yields_borrowed_items() {
    let source = r#"
fn tail(v: Vec<string>) -> Vec<string> {
    let mut rest: Vec<string> = []
    for p in v.skip(1) { rest.push(p) }
    rest
}
fn main() { println("{}", tail(["a", "b"]).len()) }
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        !generated.contains("rest.push(p);"),
        "`p` is a `&String` from `v.iter().skip(1)`; it is copied into the Vec. Got:\n{}",
        generated
    );
}

/// `v.into_iter().rev()` yields owned items: the chain is decided link by link, so `rev` on an
/// owning iterator does not turn the items into borrows (rustc E0614 `*i` on a `T`).
#[test]
fn test_adapter_on_owning_iterator_chain_keeps_items_owned() {
    let source = r#"
fn reversed<T>(items: Vec<T>) -> Vec<T> {
    let mut out = []
    for i in items.into_iter().rev() { out.push(i) }
    out
}
fn main() { println("{:?}", reversed([1, 2, 3])) }
"#;
    let generated = test_utils::compile_single(source);
    assert!(generated.contains("out.push(i);"), "owned items are pushed as they are. Got:\n{}", generated);
}

/// `if let Some(alt) = b.exit_or` where `b` is a loop variable bound by reference matches on
/// `&b.exit_or`; by value it moves out of the borrow (rustc E0507).
#[test]
fn test_if_let_on_field_of_borrowed_loop_var_borrows() {
    let source = r#"
pub struct Ex { pub detail: string }
pub struct Beat { pub exit: Ex, pub exit_or: Option<Ex> }
pub struct Flow { pub beats: Vec<Beat> }
pub fn names(flow: Flow) -> Vec<string> {
    let mut out: Vec<string> = []
    for b in flow.beats {
        out.push(b.exit.detail)
        if let Some(alt) = b.exit_or {
            out.push(alt.detail)
        }
    }
    out
}
fn main() {}
"#;
    let generated = test_utils::compile_single(source);
    assert!(generated.contains("for b in &flow.beats"), "the loop borrows. Got:\n{}", generated);
    assert!(
        generated.contains("= &b.exit_or"),
        "a field of the borrowed loop variable is matched by reference. Got:\n{}",
        generated
    );
}

/// `for who in [d.a.x, d.a.y]` moves each field into the literal; `d` is read again in the body,
/// so the fields are copied (rustc E0382 `d` partially moved).
#[test]
fn test_array_literal_iterable_copies_fields_read_again() {
    let source = r#"
pub struct Op { pub leah: string, pub kit: string }
pub struct D { pub first: Op, pub n: int }
fn find(d: D, id: string) -> int { if id == d.first.leah { 1 } else { d.n } }
fn main() {
    let d = D { first: Op { leah: "a", kit: "b" }, n: 0 }
    for who in [d.first.leah, d.first.kit] {
        println("{}", find(d, who))
    }
    println("{}", find(d, "F2"))
}
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        generated.contains("[d.first.leah.clone(), d.first.kit.clone()]"),
        "fields moved into the literal are copies while `d` is read again. Got:\n{}",
        generated
    );
}

/// A diverging block arm in `let x = match .. { Err(_) => return }` consumes auto-clone statement
/// indices as auto_clone counts them; otherwise every later statement reads the wrong clone site
/// and `Some(snap)` used twice is moved twice (rustc E0382 in Sea's dialogue_test).
#[test]
fn test_let_match_block_arm_keeps_clone_indices_aligned() {
    let source = r#"
pub struct Input { pub kind: string, pub value: Option<string> }
fn use_it(i: Input) -> int { i.kind.len() as int }
fn snapshot() -> string { "s" }
fn parse(s: string) -> Result<int, string> { if s == "" { Err("e") } else { Ok(1) } }
fn run() {
    let data = match parse("x") {
        Ok(d) => d,
        Err(_e) => return,
    }
    let snap = snapshot()
    let first = Input { kind: "world", value: Some(snap) }
    let a = use_it(first)
    let again = Input { kind: "world", value: Some(snap) }
    println("{}", a + use_it(again) + data)
}
fn main() { run() }
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        generated.contains("value: Some(snap.clone())"),
        "the first use of `snap` is copied; it is read again. Got:\n{}",
        generated
    );
}

/// `check(c.topic, c)`: the borrowed first argument stays alive while `c` moves into the owned
/// second one (rustc E0505), so the borrowed argument reads a copy of the field.
#[test]
fn test_borrowed_field_argument_before_move_of_its_root() {
    let source = r#"
pub struct Claim { pub topic: string, pub fills: Vec<string> }
fn take(c: Claim) -> Vec<string> { c.fills }
fn check(topic: string, c: Claim) -> int {
    if topic == "" { return 0 }
    take(c).len() as int
}
fn chk(c: Claim) -> int {
    check(c.topic, c)
}
fn main() { println("{}", chk(Claim { topic: "t", fills: [] })) }
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        !generated.contains("check(&c.topic, c)"),
        "`&c.topic` is alive while `c` moves. Got:\n{}",
        generated
    );
}
