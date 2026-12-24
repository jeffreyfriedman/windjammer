//! `let word = line.to_lowercase().trim()`, then uses of `word`: what `trim` borrows from is kept for as long as the
//! binding, whatever makes it (a method, a call, a list) and whatever borrows from it.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_binding_outlives_the_value_it_borrows_from() {
    let main = r#"struct Row { line: string }

fn list() -> Vec<string> { ["b", "a", "c"] }

fn kind(line: string) -> string {
    let rest = line.substring(0, line.len()).trim()
    if rest.starts_with("[") { return "list" }
    "text"
}
fn two(line: string) -> int {
    let a = line.to_lowercase().trim()
    let b = line.replace("x", " ").trim_start()
    a.len() + b.len() + a.len()
}
fn part(r: Row) -> bool {
    let rest = r.line.substring(1, 3).trim()
    rest.starts_with("a") && rest.ends_with("a")
}
fn long_words(line: string) -> int {
    let words = line.to_lowercase().split(" ")
    let mut n = 0
    for w in words { if w.len() > 1 { n += 1 } }
    n
}

fn main() {
    println("${kind("[3]")} ${kind("3")} ${two(" xAx ")} ${part(Row { line: "ba c" })} ${long_words("aa b cc")}")
    let first = list().first()
    println(first ?? "none")
    let parts = "A b C".to_lowercase().split(" ").collect::<Vec<string>>()
    let chars = "Ab".to_lowercase().chars()
    let mut n = 0
    for c in chars { if c == 'a' { n += 1 } }
    println("${parts.len()} ${parts[2]} ${n}")
    let word = " X ".to_lowercase().trim()
    let word = "${word}y ".trim()
    if word.len() > 1 {
        let tag = " <b> ".replace("<", "").trim()
        println("${word} ${tag} ${tag.len()}")
    }
    let last = "a b".to_uppercase().trim().replace("A", "z").trim()
    println(last)
}
"#;
    let dir = scratch::Scratch::new("let-view-of-temporary");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["list text 9 true 2", "b", "3 c 1", "xy b> 2", "z B"], "{err}");
}
