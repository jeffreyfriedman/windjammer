//! A method that takes `self` apart and hands out what is in it can be called on a field from a method that changes `self`.

#[path = "common/scratch.rs"]
mod scratch;

#[test]
fn an_enum_field_can_be_taken_apart_in_a_changing_method() {
    let main = r#"enum Place { Disk(string), Gone }

impl Place {
    fn require(self) -> Result<string, string> {
        match self {
            Place::Disk(path) => Ok(path),
            Place::Gone => Err("no path"),
        }
    }
    fn name(self) -> string { match self { Place::Disk(p) => p, Place::Gone => "gone" } }
    fn opt(self) -> Option<string> { match self { Place::Disk(p) => Some(p), _ => None } }
}

struct Service { place: Place, runs: int }

impl Service {
    fn run(self) -> Result<int, string> {
        let path = self.place.require()?
        self.runs = self.runs + 1
        Ok(path.len() as int)
    }
    fn label(self) -> string { self.place.name() + self.place.name() }
}

fn first(all: Vec<Place>) -> string { all[0].name() }

fn main() {
    let mut s = Service { place: Place::Disk("ab"), runs: 0 }
    println("${s.run().unwrap_or(-1)} ${s.run().unwrap_or(-1)}")
    println("${s.runs} ${s.label()} ${first([Place::Disk("x")])} ${s.place.opt().unwrap_or("-")}")
    let p = Place::Disk("q")
    println("${p.name()} ${p.name()}")
}
"#;
    let dir = scratch::Scratch::new("consuming-on-field");
    std::fs::write(dir.join("main.wj"), main).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify", "main.wj"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["2 2", "2 abab x ab", "q q"], "{err}");
}
