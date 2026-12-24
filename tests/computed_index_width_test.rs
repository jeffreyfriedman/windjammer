//! An index computed from `int`s in several steps, such as `prev[at & (WINDOW - 1)]`, is an `int` all the way and is
//! converted once, as a whole.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_computed_index_is_converted_as_a_whole() {
    let main = r#"const WINDOW: int = 8
const W2: usize = 4
struct R { buf: Vec<int>, mask: int }
impl R {
    fn at(self, i: int) -> int { self.buf[i & (WINDOW - 1)] + self.buf[i & self.mask] + self.buf[(i + 1) & (self.mask - 1)] }
    fn put(self, i: int, v: int) { self.buf[i & (WINDOW - 1)] = v }
}
fn a(prev: Vec<int>, at: int) -> int { prev[at & (WINDOW - 1)] }
fn b(prev: Vec<int>, at: int) -> int { prev[(at + 1) % WINDOW] + prev[at % (WINDOW / 2)] + prev[at - (WINDOW + 1) + 1] }
fn c(prev: Vec<int>, at: int, m: int) -> int { prev[at & (m - 1)] + prev[(at | 1) & (m - 1)] + prev[at >> (m - 6)] + prev[at ^ (m + 1)] }
fn d(prev: Vec<int>, at: int) -> int { prev[(at & (WINDOW - 1)) + 1] + prev[1 + (at & (WINDOW - 3))] + prev[(at + 1) + (at + 1) - at * 2] + prev[(at - 7) * (at - 8)] + prev[(at + 1) * (at - 8) - 5] + prev[10 - (at - 1)] }
fn main() {
    let xs = [0, 1, 2, 3, 4, 5, 6, 7]
    println("${a(xs, 9)} ${b(xs, 9)} ${c(xs, 9, 8)} ${d(xs, 9)}")
    let mut r = R { buf: xs, mask: 7 }
    r.put(10, 40)
    println("${r.at(10)}")
}
"#;
    let dir = scratch::Scratch::new("computed-index-width");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["1 4 4 15", "120"], "{err}");
}
