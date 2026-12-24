//! A type of the program called `Mat4`, `Color`, `Point` or `Size` is what its declaration says. In another module than
//! its use, it was taken for a plain copied value because of its name, whatever it holds.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn a_type_is_copied_by_its_declaration_not_by_its_name() {
    let math = r#"pub struct Mat4 { pub v: Vec<float> }

impl Mat4 {
    pub fn mul(self, o: Mat4) -> Mat4 { Mat4 { v: [self.v[0] * o.v[0]] } }
}

pub struct Color { pub name: string, pub shades: Vec<int> }

pub struct Point { pub x: int, pub y: int }

impl Point {
    pub fn add(self, o: Point) -> Point { Point { x: self.x + o.x, y: self.y + o.y } }
}

pub enum Size { Fixed(string), Auto }

impl Size {
    pub fn show(self) -> string { match self { Size::Fixed(s) => s, Size::Auto => "auto" } }
}

pub enum Rect { Small, Big }
"#;
    let main = r#"use math::{Mat4, Color, Point, Size, Rect}

fn chain(steps: Vec<float>) -> Vec<Mat4> {
    let mut out: Vec<Mat4> = []
    let n = steps.len() as int
    let mut i = 0
    while i < n {
        let parent = i - 1
        let local = Mat4 { v: [steps[i as usize]] }
        if parent < 0 {
            out.push(local)
        } else {
            let world = out[parent as usize].mul(local)
            out.push(world)
        }
        i += 1
    }
    out
}

fn darkest(colors: Vec<Color>) -> Color {
    let mut best = colors[0]
    for c in colors { if c.shades[0] < best.shades[0] { best = c } }
    best
}

fn label(c: Color) -> string { "${c.name} ${c.shades.len()}" }

fn twice(c: Color) -> string { label(c) + label(c) }

fn sum(points: Vec<Point>) -> Point {
    let mut total = Point { x: 0, y: 0 }
    for p in points { total = total.add(p) }
    let first = points[0]
    total.add(first).add(first)
}

fn wide(sizes: Vec<Size>) -> string {
    let s = sizes[0]
    both(s) + s.show()
}

fn both(s: Size) -> string { s.show() + s.show() }

fn count(rects: Vec<Rect>) -> int {
    let mut n = 0
    for r in rects { if is_big(r) { n += 1 } }
    let last = rects[1]
    if is_big(last) && is_big(last) { n + 10 } else { n }
}

fn is_big(r: Rect) -> bool { match r { Rect::Big => true, Rect::Small => false } }

fn main() {
    println("${chain([2.0, 3.0])[1].v[0]}")
    let d = darkest([Color { name: "red", shades: [5, 6] }, Color { name: "blue", shades: [2] }])
    println("${twice(d)} ${label(d)}")
    let p = sum([Point { x: 1, y: 2 }, Point { x: 3, y: 4 }])
    println("${p.x} ${p.y}")
    println("${wide([Size::Fixed("w"), Size::Auto])} ${count([Rect::Small, Rect::Big])}")
}
"#;
    let dir = scratch::Scratch::new("declared-known-name");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("wj.toml"), "[package]\nname = \"named\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(dir.join("src/math.wj"), math).unwrap();
    std::fs::write(dir.join("src/main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "src/main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["6", "blue 1blue 1 blue 1", "6 10", "www 11"], "{err}");
}
