//! A module-level `const` or `static` has the value its initializer spells in the compiled build, as in the
//! interpreter: a list, a tuple, a struct, a cast or an `if` used to be generated as the word `true`, which stopped the
//! build for most types and silently gave a `bool` constant the wrong value.

#[path = "common/scratch.rs"]
mod scratch;

use scratch::Scratch;

/// Run `files` in both engines (`wj run --verify` compares them) and return the lines the program printed.
fn verified_lines(tag: &str, files: &[(&str, &str)], entry: &str) -> Vec<String> {
    let dir = Scratch::new(tag);
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", entry])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.lines().map(str::to_string).collect()
}

#[test]
fn a_constant_computed_by_an_if_a_match_a_block_or_an_operator_keeps_its_value() {
    let main = r#"const LIMIT: int = 5
const WIDE: bool = if LIMIT > 9 { true } else { false }
const SIZE: int = 7 as int
const NAME: string = "base"
const TITLE: string = NAME
const LOW: bool = !(LIMIT > 1)
const KNOWN: bool = match LIMIT { 5 => false, _ => true }
const HIGH: bool = { LIMIT > 9 }
const RATIO: f64 = if LIMIT > 9 { 1.5 } else { 2.5 }
const DOUBLE: int = twice(LIMIT)
const NEXT: int = DOUBLE + 1
const FAR: bool = twice(LIMIT) > 99
const HALF: f64 = 6.25.sqrt()

fn twice(n: int) -> int { n * 2 }

const LABEL: string = "${LIMIT + 1} items"
const LOUD: string = NAME.to_uppercase()
const MOOD: string = if LIMIT > 9 { "high" } else { "low" }

fn length(text: string) -> int { text.len() }
fn label() -> string { LABEL }

fn main() {
    println("${DOUBLE} ${NEXT} ${twice(NEXT)} ${DOUBLE - LIMIT} ${FAR} ${HALF}")
    println("${LABEL} ${length(LABEL)} ${label()} ${LOUD} ${MOOD == "low"}")
    println("${WIDE} ${SIZE} ${TITLE}")
    println("${LOW} ${KNOWN} ${HIGH} ${RATIO}")
    if WIDE { println("wide") } else { println("narrow") }
}
"#;
    assert_eq!(verified_lines("const-if", &[("main.wj", main)], "main.wj"), ["10 11 22 5 false 2.5", "6 items 7 6 items BASE true", "false 7 base", "false false false 2.5", "narrow"]);
}

#[test]
fn a_constant_can_be_a_list_a_tuple_a_struct_or_an_enum_value() {
    let main = r#"struct Span { from: int, to: int }
enum Kind { Plain, Other(int) }

static ITEMS: Vec<int> = [1, 2, 3]
const WORDS: Vec<string> = ["one", "two"]
const ROWS: Vec<Vec<int>> = [[1], [2, 3]]
const STEPS: [int; 3] = [5, 6, 7]
const PAIR: [string; 2] = ["left", "right"]
const POINT: (int, int) = (3, 4)
const SPAN: Span = Span { from: 1, to: 9 }
const KIND: Kind = Kind::Other(3)
const MAYBE: Option<string> = Some("text")

fn total(xs: Vec<int>) -> int {
    let mut sum = 0
    for x in xs { sum += x }
    sum
}

fn longer(xs: Vec<int>) -> Vec<int> {
    let mut ys = xs
    ys.push(9)
    ys
}

fn all() -> Vec<string> { WORDS }

fn main() {
    println("${total(ITEMS)} ${longer(ITEMS).len()} ${ITEMS.len()} ${ITEMS[1]} ${ITEMS.contains(2)}")
    for w in WORDS { println(w) }
    for (i, w) in WORDS.enumerate() { println("${i} ${w}") }
    let mut kept: Vec<int> = []
    for i in ITEMS { if i > 1 { kept.push(i) } }
    let mut mine = WORDS
    mine.push("three")
    println("${kept.len()} ${mine.len()} ${all().len()} ${WORDS == mine} ${WORDS.join("-")}")
    println("${ROWS[1][1]} ${STEPS[2]} ${POINT.0 + POINT.1} ${SPAN.to - SPAN.from} ${PAIR[1]}")
    match KIND { Kind::Plain => println("plain"), Kind::Other(n) => println("other ${n}") }
    if let Some(m) = MAYBE { println("${m} ${MAYBE.is_some()}") }
}
"#;
    let want = ["6 4 3 2 true", "one", "two", "0 one", "1 two", "2 3 2 false one-two", "3 7 7 8 right", "other 3", "text true"];
    assert_eq!(verified_lines("const-values", &[("main.wj", main)], "main.wj"), want);
}

#[test]
fn a_constant_of_another_module_is_read_by_import_alias_and_path() {
    let rules = r#"pub struct Named { pub name: string, pub tags: Vec<string> }
pub const WORDS: Vec<string> = ["percent", "ratio"]
pub const LIMITS: Vec<int> = [1, 2, 3]
pub const BASE: Named = Named { name: "base", tags: ["a", "b"] }
pub const PAIRS: Vec<(string, int)> = [("x", 1), ("y", 2)]
pub const TOTAL: int = length(LIMITS)
pub const FULL: string = "${LIMITS.len()} limits"

pub struct Bag { pub words: Vec<string> }
impl Bag {
    pub fn fill(self, words: Vec<string>) { self.words = words }
}

fn known(words: Vec<string>, word: string) -> bool {
    for w in words { if w == word { return true } }
    false
}
fn length(words: Vec<int>) -> int { words.len() }
fn count(words: Vec<string>) -> int { words.len() }

pub fn allowed(word: string) -> bool { word == "" || known(WORDS, word) || known(BASE.tags, word) }

pub fn filled() -> int {
    let mut bag = Bag { words: [] }
    bag.fill(WORDS)
    bag.words.len() + count(WORDS) + count(BASE.tags)
}
"#;
    // the inline module's `MAX` is a list, and `i64::MAX` is still the number
    let main = r#"use rules::WORDS
use rules::Named
use rules::LIMITS as CAPS
use rules::{FULL, TOTAL}
use rules::TOTAL as SUM

const NEXT: int = TOTAL + 1
const AFTER: int = SUM + rules::TOTAL + NEXT

mod rules

mod inner {
    pub const MAX: Vec<int> = [4, 5]
    pub fn first() -> int { MAX[0] }
}

fn listed(words: Vec<string>, word: string) -> bool {
    for w in words { if w == word { return true } }
    false
}

fn main() {
    println("${listed(WORDS, "ratio")} ${listed(rules::WORDS, "inch")} ${rules::WORDS[0]} ${CAPS.len()}")
    for (name, n) in rules::PAIRS { println("${name}=${n}") }
    let mut total = 0
    for n in rules::LIMITS { total += n }
    let copy = Named { name: "copy", tags: rules::BASE.tags }
    println("${rules::allowed("ratio")} ${rules::allowed("b")} ${rules::allowed("c")} ${rules::filled()} ${TOTAL + rules::TOTAL}")
    println("${FULL} ${rules::FULL.len()} ${listed(WORDS, FULL)}")
    let name = rules::BASE.name
    println("${total} ${copy.name} ${copy.tags.len()} ${name} ${listed(rules::BASE.tags, rules::BASE.name)}")
    println("${NEXT} ${AFTER} ${NEXT * AFTER} ${crate::rules::TOTAL + 1}")
    println("${inner::first()} ${inner::MAX.len()} ${i64::MAX > 0}")
}
"#;
    let toml = "[package]\nname = \"report\"\nversion = \"0.1.0\"\n";
    let files = [("wj.toml", toml), ("src/rules.wj", rules), ("src/main.wj", main)];
    let want = ["true false percent 3", "x=1", "y=2", "true true false 6 6", "3 limits 8 false", "6 copy 2 base false", "4 10 40 4", "4 2 true"];
    assert_eq!(verified_lines("const-modules", &files, "src/main.wj"), want);
}

#[test]
fn a_constant_of_another_package_is_read_by_import_and_path() {
    let lib = "pub const NAMES: Vec<string> = [\"red\", \"blue\"]\npub const SIZES: Vec<int> = [4, 5]\npub const ON: bool = if 2 > 3 { true } else { false }\npub const SUM: int = total()\npub fn total() -> int { SIZES[0] + SIZES[1] }\npub const COUNT: string = \"${SIZES.len()} sizes\"\n";
    let main = r#"use shelf::NAMES

const MORE: int = shelf::SUM + 2

fn joined(xs: Vec<string>) -> string { xs.join("+") }

fn main() {
    println("${joined(NAMES)} ${NAMES.len()} ${shelf::ON} ${shelf::COUNT} ${shelf::SUM + 1} ${MORE}")
    for s in shelf::SIZES { println("${s}") }
}
"#;
    let files = [
        ("shelf/wj.toml", "[package]\nname = \"shelf\"\nversion = \"0.1.0\"\n"),
        ("shelf/src/lib.wj", lib),
        ("app/wj.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nshelf = { path = \"../shelf\" }\n"),
        ("app/src/main.wj", main),
    ];
    assert_eq!(verified_lines("const-packages", &files, "app/src/main.wj"), ["red+blue 2 false 2 sizes 10 11", "4", "5"]);
}
