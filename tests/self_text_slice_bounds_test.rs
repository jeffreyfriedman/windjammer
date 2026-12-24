//! `self.text = self.text[0..self.text.len() - 2]`: the bounds of a slice of a field read the same field in place. They
//! were named in a temporary that nothing declared. A method of the program called `slice` still gets its temporary.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_field_is_sliced_by_its_own_length() {
    let main = r#"struct Line { cur: string, open: Vec<string> }

impl Line {
    fn close(self) {
        let mut i = 0
        while i < self.open.len() as int {
            if self.open[i] == "~~" && self.cur.ends_with("~~") {
                self.cur = self.cur[0..self.cur.len() - 2]
            } else {
                self.cur += self.open[i]
            }
            i += 1
        }
    }
    fn drop_last(self) { self.cur = self.cur[0..self.cur.len() - 1] }
    fn drop_first(self) { self.cur = self.cur.substring(1, self.cur.len()) }
}

struct Window { items: Vec<int> }

impl Window {
    fn slice(self, at: int, more: int) -> int { self.items[at] + more }
    fn grow(self) -> int {
        self.items.push(1)
        self.items.len()
    }
}

struct Pane { window: Window }

impl Pane {
    fn grown(self) -> int { self.window.slice(0, self.window.grow()) }
}

fn main() {
    let mut l = Line { cur: "a~~", open: ["~~", "bcd"] }
    l.close()
    println(l.cur)
    l.drop_last()
    l.drop_first()
    println(l.cur)
    let mut p = Pane { window: Window { items: [4] } }
    println("${p.grown()}")
}
"#;
    let dir = scratch::Scratch::new("self-text-slice");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["abcd", "bc", "6"], "{err}");
}
