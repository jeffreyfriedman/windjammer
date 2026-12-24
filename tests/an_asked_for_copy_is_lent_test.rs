//! `bump(c.clone())` hands `bump` a copy (SPEC-OWN-003): when `bump` changes its parameter, `c` stays as it was. The
//! compiled build dropped the copy and lent `c` itself, so `c` changed without an error.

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
fn a_copy_handed_to_a_function_that_changes_it_leaves_the_original() {
    let main = r#"struct Counter { n: int, name: string }
fn bump(c: Counter) -> int { c.n = c.n + 1  c.n }
fn twice(c: Counter) -> int { bump(c.clone()) + c.n }
fn on_param(c: Counter) -> int { c.n = c.n + 10  bump(c.clone()) + c.n }
fn main() {
    let mut c = Counter { n: 1, name: "c" }
    println("${bump(c.clone())} ${c.n}")
    println("${twice(c)} ${c.n}")
    println("${on_param(c)} ${c.n}")
    let d = Counter { n: 5, name: "d" }
    println("${bump(d.clone())} ${d.n}")
}
"#;
    assert_eq!(verified("copy_fn", main), ["2 1", "3 1", "23 11", "6 5"]);
}

#[test]
fn a_copy_of_a_field_an_item_or_self_leaves_the_original() {
    let main = r#"struct Counter { n: int, name: string }
impl Counter {
    fn own_copy(self) -> int { bump(self.clone()) + self.n }
}
struct Bank { spare: Counter, total: int }
impl Bank {
    fn take(self, c: Counter) -> int { c.n = c.n + 1  self.total = self.total + c.n  self.total }
    fn try_spare(self) -> int { bump(self.spare.clone()) + self.spare.n }
    fn feed(self) -> int { self.take(self.spare.clone()) + self.spare.n }
}
fn bump(c: Counter) -> int { c.n = c.n + 1  c.n }
fn grow(v: Vec<int>) -> int { v.push(9)  v.len() }
fn rename(s: string) -> int { s.push_str("!")  s.len() }
fn main() {
    let c = Counter { n: 1, name: "c" }
    println("${c.own_copy()} ${c.n}")
    let mut b = Bank { spare: Counter { n: 7, name: "s" }, total: 0 }
    println("${b.take(c.clone())} ${c.n}")
    println("${b.try_spare()} ${b.spare.n}")
    println("${b.feed()} ${b.spare.n}")
    let v = [1, 2]
    println("${grow(v.clone())} ${v.len()}")
    let many = [Counter { n: 3, name: "m" }]
    println("${bump(many[0].clone())} ${many[0].n}")
    for m in many { println("${bump(m.clone())} ${m.n}") }
    let s = "hey"
    println("${rename(s.clone())} ${s}")
}
"#;
    assert_eq!(verified("copy_place", main), ["3 1", "2 1", "15 7", "17 7", "3 2", "4 3", "4 3", "4 hey"]);
}

#[test]
fn a_copy_in_a_match_scrutinee_call_leaves_the_original() {
    let main = r#"struct Counter { n: int, name: string }
struct Bank { total: int }
impl Bank {
    fn take(self, c: Counter) -> int { c.n = c.n + 1  self.total = self.total + c.n  self.total }
}
fn main() {
    let c = Counter { n: 1, name: "c" }
    let mut b = Bank { total: 0 }
    match b.take(c.clone()) {
        2 => println("two ${c.n}"),
        other => println("other ${other} ${c.n}"),
    }
}
"#;
    assert_eq!(verified("copy_match", main), ["two 1"]);
}

#[test]
fn a_copy_piped_into_a_method_stage_leaves_the_original() {
    let main = r#"struct Counter { n: int, name: string }
struct Bank { total: int }
impl Bank {
    fn take(self, c: Counter) -> int { c.n = c.n + 1  self.total = self.total + c.n  self.total }
}
fn main() {
    let c = Counter { n: 1, name: "c" }
    let mut b = Bank { total: 0 }
    let t = c.clone() |> b.take(_)
    println("${t} ${c.n}")
}
"#;
    assert_eq!(verified("copy_pipe", main), ["2 1"]);
}
