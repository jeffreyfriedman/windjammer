//! `x.cmp(y)` compares two values of one type: a number bound without a type (`let x = 5`) takes the width of the
//! declared number it is compared with, on either side, as it does for `x == y`. In a closure over a list the elements are
//! what the list holds, so `|p| k * p.at` computes in the width of `p.at` and cuts nothing.

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROGRAM: &str = r#"use std::cmp::Ordering

struct Ev { at: int, small: i16, weight: f32 }

fn main() {
    let e = Ev { at: 2, small: 4, weight: 2.5 }
    let a = 5
    println("${a.cmp(e.at) == Ordering::Greater}")
    let b = 5
    println("${e.at.cmp(b) == Ordering::Less}")
    let c = 5
    println("${c.cmp(&e.small) == Ordering::Greater}")
    let d = 2.5
    println("${d.partial_cmp(e.weight) == Some(Ordering::Equal)}")
    let k = 2
    let mut evs = [Ev { at: 1, small: 1, weight: 0.5 }, Ev { at: 3, small: 1, weight: 0.5 }]
    evs.sort_by(|p, q| (q.at * k).cmp(p.at * k))
    println("${evs[0].at}")
    let big = 3000000000
    println("${big.cmp(e.at) == Ordering::Greater}")
    let t = 7
    println("${t.cmp((e.at + 1) * k) == Ordering::Greater}")
}
"#;

// Must-fail: let `emit_comparison_constraint` answer `false` and `a`, `b` and `c` stay `i32` (E0308).
#[test]
fn a_number_without_a_type_takes_the_width_it_is_compared_with() {
    let d = TempDir::new().expect("tempdir");
    let main = d.path().join("main.wj");
    std::fs::write(&main, PROGRAM).expect("write");
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(&main).current_dir(d.path()).output().expect("wj");
        assert!(o.status.success(), "{engine}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout), "true\ntrue\ntrue\ntrue\n3\ntrue\ntrue\n", "{engine}");
    }
}

const KEYS: &str = r#"struct Ev { at: int }

struct Log { evs: Vec<Ev> }

fn events() -> Vec<Ev> { [Ev { at: 4294967297 }, Ev { at: 3 }] }

fn main() {
    let a = 2
    let mut xs = [Ev { at: 4294967297 }, Ev { at: 3 }]
    xs.sort_by_key(|p| a * p.at)
    println("${xs[0].at}")
    let b = 2
    let mut ys = events()
    ys.sort_by_key(|p| b * p.at)
    println("${ys[0].at}")
    let c = 2
    let mut log = Log { evs: events() }
    log.evs.sort_by_key(|p| c * p.at)
    println("${log.evs[0].at}")
    let d = 2
    println("${[Ev { at: 3 }, Ev { at: 4294967297 }].iter().map(|p| d * p.at).max().unwrap_or(0)}")
    let f = 2
    let g = 2
    let zs = events()
    println("${zs.iter().max_by_key(|p| f * p.at).map(|p| p.at).unwrap_or(0)}")
    println("${zs.iter().min_by_key(|p| g * p.at).map(|p| p.at).unwrap_or(0)}")
}
"#;

// Must-fail: leave `keyed_method_params` out of `prepare_closure_param_types` and the lists come out unsorted; leave
// `Expression::Array` out of `static_type` and `max` is 6. Neither gives a message.
#[test]
fn a_key_closure_computes_in_the_width_of_the_field() {
    let d = TempDir::new().expect("tempdir");
    let main = d.path().join("main.wj");
    std::fs::write(&main, KEYS).expect("write");
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(&main).current_dir(d.path()).output().expect("wj");
        assert!(o.status.success(), "{engine}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&o.stdout), "3\n3\n3\n8589934594\n4294967297\n3\n", "{engine}");
    }
}
