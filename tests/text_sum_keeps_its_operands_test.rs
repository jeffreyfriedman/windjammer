//! `a + b` on two texts makes a new text and leaves `a` and `b` as they were, wherever the sum is used. The compiled
//! build used Rust's `+`, which consumes its left operand and doesn't take a borrowed one: `have == a + b` on
//! parameters didn't build, and neither did reading `a` again after `"${a + b}"`.

#[path = "common/scratch.rs"]
mod scratch;

fn verified(tag: &str, main: &str) -> Vec<String> {
    let dir = scratch::Scratch::new(tag);
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.lines().map(str::to_string).collect()
}

#[test]
fn a_sum_of_two_texts_leaves_both_usable() {
    let main = r#"const DASH: string = "-"

struct Tag { name: string, note: string }

impl Tag {
    fn both(self) -> string { self.name + self.note }
    fn is(self, x: string) -> bool { x == self.name + self.note }
    fn add(self, x: string) { self.note = self.note + x }
}

fn has(have: string, a: string, b: string) -> bool { have == a + b }
fn three(a: string, b: string, c: string) -> string { a + b + c }
fn size(a: string, b: string) -> int { (a + b).len() }
fn listed(a: string, b: string) -> bool { ["xy"].contains(a + b) }
fn branch(a: string, b: string) -> int { if a + b == "xy" { 1 } else { 0 } }
fn arm(a: string, b: string) -> int { match a + b { "xy" => 1, _ => 0 } }
fn nested(a: string, b: string) -> string { three(a + b, DASH, b + a) }
fn both_ways(a: string, b: string) -> bool { a + b != b + a }
fn list(a: string, b: string) -> Vec<string> { [a + b, a] }
fn number(a: string, n: int) -> string { a + n.to_string() + a }
fn make(n: int) -> string { "m${n}" }

fn main() {
    println("${has("xy", "x", "y")} ${three("a", "b", "c")} ${size("a", "b")} ${listed("x", "y")}")
    println("${branch("x", "y")} ${arm("x", "y")} ${nested("x", "y")} ${both_ways("x", "y")} ${list("x", "y").len()} ${number("a", 3)}")
    let a = make(1)
    let b = make(2)
    println("${a + b}")
    println(a)
    let c = a + b
    println("${a} ${b} ${a + b == c} ${a + DASH + b}")
    let mut tag = Tag { name: make(3), note: make(4) }
    println(tag.name + tag.note)
    tag.add(DASH)
    println("${tag.both()} ${tag.is("m3m4-")} ${tag.name}")
    let xs = [make(5), make(6)]
    println(xs[0] + xs[1])
    println(xs[0])
    let mut s = "s"
    for w in ["p", "q"] { s = s + w + a }
    println("${s} ${a}")
    s = s + s
    println(s)
    s = three(s + a, s, a)
    println(s)
}
"#;
    let want = [
        "true abc 2 true",
        "1 1 xy-yx true 2 a3a",
        "m1m2",
        "m1",
        "m1 m2 true m1-m2",
        "m3m4",
        "m3m4- true m3",
        "m5m6",
        "m5",
        "spm1qm1 m1",
        "spm1qm1spm1qm1",
        "spm1qm1spm1qm1m1spm1qm1spm1qm1m1",
    ];
    assert_eq!(verified("text-sum", main), want);
}

/// Where the first text isn't read again the sum may reuse it: not while a view of it is, nor in a closure or a
/// loop that runs again.
#[test]
fn a_sum_reuses_only_a_text_nobody_reads_again() {
    let main = r#"fn viewed(t: string) -> string {
    let a = t + "!"
    let view = a.trim()
    let c = a + t
    "${view}${c}"
}

fn captured(t: string) -> string {
    let f = |x: string| t + x
    let a = f("1")
    let b = f("2")
    "${a}${b}"
}

fn in_a_loop(t: string) -> string {
    let a = t + "z"
    let mut r = ""
    for i in 0..2 {
        let c = a + t
        r = r + c
    }
    r
}

fn in_a_branch(t: string, on: bool) -> string {
    let a = t + "z"
    if on {
        let c = a + t
        return c
    }
    a
}

fn last(t: string) -> string {
    let a = t + "z"
    let b = t + "y"
    let c = a + b + a
    let d = b + c
    d
}

fn main() {
    println("${viewed("k")} ${captured("t")} ${in_a_loop("l")}")
    println("${in_a_branch("c", true)} ${in_a_branch("c", false)} ${last("w")}")
}
"#;
    assert_eq!(verified("text-sum-reuse", main), ["k!k!k t1t2 lzllzl", "czc cz wywzwywz"]);
}
