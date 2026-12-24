//! `[self, other]` puts `self` into a list, and the list owns its elements: the method takes `self` by value in the
//! generated Rust, as it does for `Rule { ev: self }`. The same holds for a tuple and for a list in a list.

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"struct Ev { at: int, name: string }

impl Ev {
    fn sum(self, other: Ev) -> int {
        let pair = [self, other]
        let mut n = 0
        for p in pair { n += p.at }
        n
    }
    fn alone(self) -> Vec<Ev> { [self] }
    fn nested(self) -> int {
        let xs = [[self]]
        xs[0][0].at
    }
    fn tagged(self) -> int {
        let t = (self, 4)
        t.0.at + t.1
    }
    fn picked(self, first: bool) -> int {
        if first {
            let xs = [self]
            return xs[0].at
        }
        self.at * 10
    }
    fn count_with(self) -> int { count([self]) }
    fn twice(self) -> int { [self, self].len() as int }
    fn read(self) -> int { [self.at, 1].len() as int }
}

fn count(xs: Vec<Ev>) -> int { xs.len() as int }

fn ev(at: int) -> Ev { Ev { at: at, name: "e${at}" } }

fn main() {
    println("${ev(1).sum(ev(2))}")
    println("${ev(3).alone()[0].name}")
    println("${ev(5).nested()} ${ev(6).tagged()} ${ev(7).picked(true)} ${ev(8).picked(false)}")
    println("${ev(9).count_with()} ${ev(9).read()} ${ev(9).twice()}")
    let kept = ev(1)
    println("${kept.read()} ${kept.name}")
}
"#;

// Must-fail: let `list_or_tuple_holds_self` answer `false` and the compiled run is refused (`expected &Ev, found Ev`).
#[test]
fn a_method_that_puts_self_into_a_list_takes_it_by_value() {
    let d = TempDir::new().expect("tempdir");
    let main = d.path().join("main.wj");
    std::fs::write(&main, PROGRAM).expect("write");
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(&main).current_dir(d.path()).output().expect("wj");
        assert!(o.status.success(), "{engine}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout), "3\ne3\n5 10 7 80\n1 2 2\n2 e1\n", "{engine}");
    }
}
