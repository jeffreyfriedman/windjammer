//! `match toks[i]` on a list of an enum of numbers matches the item itself. It was generated as `match *toks[i]`, though an
//! item of a borrowed list is a place of its own type and not a reference.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn an_enum_of_numbers_is_matched_in_a_list() {
    let main = r#"enum Tok { Number { value: float, whole: bool }, Pair(float, int), End }

struct Reader { toks: Vec<Tok>, rows: Vec<Vec<Tok>>, seen: int }

impl Reader {
    fn first(self) -> int { match self.toks[0] { Tok::Number { value, whole } => value as int, _ => 0 } }
    fn step(self, at: int) {
        match self.toks[at] {
            Tok::Pair(a, n) => { self.seen += a as int + n },
            _ => { self.seen += 1 },
        }
    }
    fn cell(self, r: int, c: int) -> float {
        match self.rows[r][c] { Tok::Number { value, whole } => value, _ => -1.0 }
    }
}

fn total(toks: Vec<Tok>) -> int {
    let mut sum = 0
    for i in 0..toks.len() {
        match toks[i] {
            Tok::Number { value, whole } => { if whole { sum = sum + value as int } },
            Tok::Pair(a, n) => { sum += a as int * n },
            Tok::End => {},
        }
    }
    sum
}
fn head(toks: Vec<Tok>) -> int { match toks[0] { Tok::Number { value, whole } => value as int, _ => 0 } }

fn main() {
    let toks = [Tok::Number { value: 3.5, whole: true }, Tok::Pair(2.5, 4), Tok::End]
    println("${total(toks)} ${head(toks)}")
    let mut r = Reader { toks: toks, rows: [[Tok::End, Tok::Number { value: 0.5, whole: false }]], seen: 0 }
    r.step(1)
    r.step(2)
    println("${r.first()} ${r.seen} ${r.cell(0, 1)} ${r.cell(0, 0)}")
}
"#;
    let dir = scratch::Scratch::new("match-copy-item");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["11 3", "3 7 0.5 -1"], "{err}");
}
