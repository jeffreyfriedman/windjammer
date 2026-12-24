//! `[x; n]` with an `int` length builds: `n` is a `usize` in the generated Rust, as an index is, and a text element is
//! owned as in any other list.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_repeated_list_takes_an_int_length() {
    let main = r#"struct Grid { w: int, h: int, cells: Vec<int> }
impl Grid {
    fn new(w: int, h: int) -> Grid { Grid { w: w, h: h, cells: [0; w * h] } }
    fn row(self) -> Vec<bool> { [false; self.w] }
}

fn count(n: int) -> int {
    let mut class: Vec<int> = [1; n]
    let mut i = 0
    let mut hits = 0
    while i < n {
        if i + 1 < n { hits += class[i] }
        i += 1
    }
    hits + class.len()
}
fn names(n: int) -> Vec<string> { ["x"; n] }
fn small(n: u32) -> Vec<int> { [2; n as int] }

fn main() {
    let g = Grid::new(2, 3)
    println("${count(4)} ${g.cells.len()} ${g.row().len()} ${names(3).join("")} ${small(2)[1]}")
    let mut size = 4
    size += 1
    let a = [0; size]
    let b = [0.5; a.len()]
    let c: Vec<Vec<int>> = [[0; 2]; size - 3]
    let lens = [1, 2]
    println("${a.len()} ${b.len()} ${c.len()} ${c[0].len()} ${[9; lens[1]].len()} ${[0; 3].len()} ${count(0)}")
}
"#;
    let dir = scratch::Scratch::new("repeat-list-count");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["7 6 2 xxx 2", "5 5 2 2 2 3 0"], "{err}");
}
