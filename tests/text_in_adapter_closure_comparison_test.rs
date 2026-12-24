//! The parameter of a `filter`, `find` or `take_while` closure over the parts of a text or over a list of texts compares
//! with a text literal, a parameter and an owned text, after another adapter too.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn text_items_compare_with_literals_in_adapter_closures() {
    let main = r#"struct Op { name: string, size: int }
fn words(t: string) -> Vec<string> { t.split(" ").filter(|w| w != "").collect() }
fn words2(t: string) -> Vec<string> { t.split(" ").filter(|w| "" != w && w != "b").map(|w| w.to_uppercase()).collect() }
fn lines(t: string) -> int { t.lines().filter(|l| l != "").count() }
fn owned(v: Vec<string>) -> Vec<string> { v.iter().filter(|w| w != "x").cloned().collect() }
fn into(v: Vec<string>) -> Vec<string> { v.into_iter().filter(|w| w != "x").collect() }
fn eqs(t: string, skip: string) -> Vec<string> { t.split(",").filter(|w| w == skip || w == "z").collect() }
fn big(v: Vec<Op>) -> int { v.iter().filter(|o| o.name != "" && o.size > 1).count() }
fn trims(t: string) -> Vec<string> { t.split(",").map(|p| p.trim()).filter(|p| p != "").collect() }
fn upper(t: string) -> int { t.split(",").map(|p| p.to_uppercase()).filter(|p| p != "" && p < "C").count() }
fn chars(t: string) -> int { t.chars().filter(|c| c != 'a').count() }
fn skip(t: string) -> int { t.split(" ").skip_while(|w| w == "").take_while(|w| w != "q").count() }
fn after(v: Vec<string>, t: string, low: string) -> int { v.iter().filter(|w| w > "m" && w >= low).count() + t.split(" ").filter(|w| w < "m").count() }
fn local(v: Vec<string>, t: string) -> int { let own = "x" + ""; let mine = "x" + ""; v.iter().filter(|w| w == own).count() + t.split(" ").filter(|w| w == mine).count() }
fn has(v: Vec<string>) -> bool { v.iter().find(|w| w == "y").is_some() && v.iter().any(|w| w == "x") && v.iter().position(|w| w == "y") == Some(1) }
fn nums(v: Vec<int>) -> int { v.iter().map(|n| n * 2).filter(|n| n > 2).count() }
fn main() {
    println("${words("a  b c").len()} ${words2("a  b c").len()} ${lines("a\n\nb")}")
    println("${owned(["x", "y"]).len()} ${into(["x", "y"]).len()} ${eqs("a,z,b,a", "a").len()}")
    println("${big([Op { name: "a", size: 3 }, Op { name: "", size: 3 }])} ${trims("a, ,b").len()} ${chars("banana")} ${skip(" a b q c")}")
    println("${upper("a,,b,c")} ${after(["a", "n", "z"], "a n b", "o")} ${local(["x", "y"], "x y x")} ${has(["x", "y"])} ${nums([1, 2, 3])}")
}
"#;
    let dir = scratch::Scratch::new("text-adapter-closure");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["3 2 2", "1 1 3", "1 2 3 2", "2 3 3 true 2"], "{err}");
}
