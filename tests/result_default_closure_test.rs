//! `r ?? default` on a `Result` hands the error to the closure Rust asks for, whatever builds the `Result`
//! (`text.parse::<int>()` included) and whatever the default reads.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_computed_default_of_a_result_builds() {
    let main = r#"struct Row { cells: Vec<string>, r: Result<int, string>, o: Option<int> }
impl Row {
    fn at(self, i: int) -> int { self.cells[i].parse::<int>() ?? -1 }
    fn half(self) -> f64 { self.cells[1].trim().parse::<f64>() ?? -0.5 }
}

fn seq(text: string) -> int { text.parse::<int>() ?? -1 }
fn below() -> int { -9 }
fn half(n: int) -> Result<int, string> { if n % 2 == 0 { Ok(n / 2) } else { Err("odd") } }

fn main() {
    println("${seq("4")} ${seq("x")}")
    let k = 5
    let t = "x"
    println("${t.parse::<int>() ?? k + 1} ${half(3) ?? below()} ${half(3) ?? k - 7} ${half(4) ?? k}")
    let row = Row { cells: ["7", "q"], r: half(7), o: None }
    println("${row.at(0)} ${row.at(1)} ${row.half()} ${row.o ?? -3} ${row.o ?? k * 2} ${row.r ?? k - 9}")
    let v: int = "z".parse::<int>() ?? below()
    let w = t.parse::<int>().unwrap_or_else(|_| -4)
    let xs = ["1", "b", "3"].map(|s| s.parse::<int>() ?? -1).collect::<Vec<int>>()
    println("${v} ${w} ${xs[1]} ${xs.len()} ${t.parse::<int>().is_ok()} ${"12".parse::<int>() ?? 0}")
}
"#;
    let dir = scratch::Scratch::new("result-default-closure");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["4 -1", "6 -9 -2 2", "7 -1 -0.5 -3 10 -4", "-9 -4 -1 3 false 12"], "{err}");
}
