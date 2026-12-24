//! A `char` value given to a method of a text (`text.contains(ch)`, `text.split(ch)`) is passed by value in the
//! compiled build: it was borrowed like the argument of `Vec::contains`, and `&char` is no pattern in Rust.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_char_from_anywhere_is_a_pattern_of_a_text_method() {
    let main = r#"struct Doc { text: string, mark: char }

fn digit(ch: char) -> bool { "0123".contains(ch) }
fn held(s: string, ch: char) -> bool { s.contains(ch) }
fn field(d: Doc) -> bool { d.text.contains(d.mark) }
fn starts(s: string, ch: char) -> bool { s.starts_with(ch) }
fn ends(s: string, ch: char) -> bool { s.ends_with(ch) }
fn at(s: string, ch: char) -> bool { s.find(ch).is_some() }
fn swap(s: string, ch: char) -> string { s.replace(ch, "-") }
fn listed(xs: Vec<char>, ch: char) -> bool { xs.contains(ch) }
fn in_word(s: string, part: string) -> bool { s.contains(part) }
fn vowels_of(s: string) -> int {
    let mut n = 0
    for ch in s.chars() { if "aeiou".contains(ch) { n += 1 } }
    n
}

fn main() {
    println("${digit('1')} ${held("abc", 'z')} ${field(Doc { text: "abc", mark: 'b' })} ${vowels_of("hello")}")
    println("${starts("abc", 'a')} ${ends("abc", 'a')} ${at("abc", 'c')} ${swap("a.b", '.')}")
    let vowels = "aeiou"
    let c = 'e'
    println("${vowels.contains(c)} ${"a b".to_uppercase().contains(c)} ${"hello".chars().filter(|c| vowels.contains(c)).count()}")
    println("${"hello".chars().any(|c| "xyz".contains(c))} ${listed(['a', 'b'], c)} ${in_word("abc", "bc")}")
    for part in "a,b;c".split(',') { println(part) }
    let comma = ','
    for part in "d,e".split(comma) { println(part) }
}
"#;
    let dir = scratch::Scratch::new("text-char-argument");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    let want = ["true false true 2", "true false true a-b", "true false 2", "false false true", "a", "b;c", "d", "e"];
    assert_eq!(out.lines().collect::<Vec<_>>(), want, "{err}");
}
