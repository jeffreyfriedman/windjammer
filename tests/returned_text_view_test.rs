//! `field.trim()` and `text[a..b]` are views of a text (`&str` in Rust). Where a place owns its text, the compiled build
//! copies the view, as the interpreter's value semantics say: a result, a match arm, a payload, a field, a tuple slot, a
//! typed `let`, an owned parameter. Where it is only read, nothing is copied.

#[path = "common/scratch.rs"]
mod scratch;

fn verified_lines(tag: &str, main: &str) -> Vec<String> {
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
fn a_trimmed_text_is_a_result_an_arm_or_a_payload() {
    let main = r#"struct Out { text: string, n: int }

fn plain(o: Out) -> string { o.text.trim() }
fn front(o: Out) -> string { o.text.trim_start() }
fn param(s: string) -> string { s.trim() }
fn arm(r: Result<Out, string>) -> string { match r { Ok(o) => o.text.trim(), Err(e) => e.trim() } }
fn fails(o: Out) -> Result<int, string> {
    if o.n > 1 { return Err(o.text.trim()) }
    Err(o.text.trim_end())
}
fn good(o: Out) -> Result<string, string> { Ok(o.text.trim()) }
fn some(o: Out) -> Option<string> { Some(o.text.trim()) }
fn choose(o: Out) -> string { if o.n > 1 { o.text.trim() } else { "none" } }
fn early(o: Out) -> string {
    if o.n > 1 { return o.text.trim() }
    o.text
}
fn opened(r: Result<Out, string>) -> string { if let Ok(o) = r { o.text.trim() } else { "closed" } }
fn new(text: string, n: int) -> Out { Out { text: text, n: n } }

fn main() {
    println("[${opened(Ok(new(" z ", 1)))}] [${opened(Err("no"))}]")
    println("[${plain(new(" a ", 1))}] [${front(new(" b ", 1))}] [${param(" c ")}] [${arm(Ok(new(" d ", 1)))}] [${arm(Err(" e "))}]")
    println("[${fails(new(" f ", 2)).unwrap_err()}] [${fails(new(" g ", 1)).unwrap_err()}] [${good(new(" h ", 1)) ?? ""}]")
    println("[${some(new(" i ", 1)) ?? ""}] [${choose(new(" j ", 2))}] [${early(new(" k ", 2))}]")
}
"#;
    assert_eq!(verified_lines("view-result", main), ["[z] [closed]", "[a] [b ] [c] [d] [e]", "[f] [ g] [h]", "[i] [j] [k]"]);
}

const PLACES: &str = r#"struct Out { text: string, n: int }
struct Named { name: string }
struct Keeper { names: Vec<string> }

impl Keeper {
    fn add(self, name: string) { self.names.push(name) }
    fn has(self, name: string) -> bool { self.names.contains(name) }
}

fn keep(name: string) -> Named { Named { name: name } }
fn length(name: string) -> int { name.len() }
fn pair(o: Out) -> (string, int) { (o.text.VIEW, 1) }
fn field(o: Out) -> Named { Named { name: o.text.VIEW } }
fn new(text: string, n: int) -> Out { Out { text: text, n: n } }

fn main() {
    let o = new(" a ", 1)
    let typed: string = o.text.VIEW
    let arm = match o.n { 1 => o.text.VIEW, _ => "none" }
    let mut kept = "x"
    kept = o.text.VIEW
    println("[${typed}] [${arm}] [${kept}] [${keep(o.text.VIEW).name}] [${pair(new(" b ", 1)).0}] [${field(new(" c ", 1)).name}]")
    let mut names = Keeper { names: [] }
    names.add(o.text.VIEW)
    let view = o.text.VIEW
    println("${names.has(view)} ${names.has(o.text.VIEW)} ${length(o.text.VIEW)} ${length(view)} ${view == typed}")
    names.add(view)
    println("${names.names.len()}")
}
"#;

#[test]
fn a_trimmed_text_is_a_field_a_slot_a_local_or_an_owned_argument() {
    let want = ["[a] [a] [a] [a] [b] [c]", "true true 1 1 true", "2"];
    assert_eq!(verified_lines("view-places-trim", &PLACES.replace("VIEW", "trim()")), want);
}

#[test]
fn a_slice_of_a_text_is_a_field_a_slot_a_local_or_an_owned_argument() {
    let want = ["[ a] [ a] [ a] [ a] [ b] [ c]", "true true 2 2 true", "2"];
    assert_eq!(verified_lines("view-places-slice", &PLACES.replace(".VIEW", "[0..2]")), want);
}
