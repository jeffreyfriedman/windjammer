//! A test function that the program itself calls is there in every build, not only in the test build. It used to be generated
//! as `#[test]` alone, so `fn main() { test_adds() }` compiled to "cannot find function `test_adds`".

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj(dir: &Path, args: &[&str]) -> Output {
    Command::new(WJ).args(args).current_dir(dir).output().unwrap()
}

fn runs_alike(dir: &Path, file: &str, expected: &str) {
    for mode in ["--interpret", "--compiled"] {
        let o = wj(dir, &["run", mode, file]);
        assert_eq!(String::from_utf8_lossy(&o.stdout), expected, "{file} {mode}: {}", String::from_utf8_lossy(&o.stderr));
    }
}

const BY_NAME: &str = "fn test_adds() {\n    assert_eq(1 + 1, 2)\n    println(\"adds\")\n}\n\nfn test_alone() {\n    assert(true)\n}\n\nfn main() {\n    test_adds()\n    println(\"done\")\n}\n";

#[test]
fn a_program_calls_its_own_test_function() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("adds_test.wj"), BY_NAME).unwrap();
    runs_alike(tmp.path(), "adds_test.wj", "adds\ndone\n");
    let decorated = "struct Suite { runs: int }\n\nimpl Suite {\n    fn all(self) -> int {\n        adds()\n        self.runs\n    }\n}\n\n@test\nfn adds() {\n    assert_eq(1 + 1, 2)\n    println(\"adds\")\n}\n\nfn main() {\n    println(\"${Suite { runs: 1 }.all()}\")\n}\n";
    fs::write(tmp.path().join("suite.wj"), decorated).unwrap();
    runs_alike(tmp.path(), "suite.wj", "adds\n1\n");
}

#[test]
fn wj_test_still_runs_it_as_a_test() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("src")).unwrap();
    fs::create_dir_all(tmp.path().join("tests")).unwrap();
    fs::write(tmp.path().join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(tmp.path().join("src/main.wj"), "fn main() {}\n").unwrap();
    fs::write(tmp.path().join("tests/adds_test.wj"), BY_NAME).unwrap();
    for args in [&["test"][..], &["test", "--interpret"][..]] {
        let o = wj(tmp.path(), args);
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success() && text.contains("2 passed"), "{args:?}: {text}");
    }
}

/// Only a test that ordinary code calls is in the ordinary build.
#[test]
fn a_test_nothing_calls_stays_out_of_the_program() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("adds_test.wj"), BY_NAME).unwrap();
    let o = wj(tmp.path(), &["build", "adds_test.wj", "--no-cargo", "-o", "out"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let rust = fs::read_to_string(tmp.path().join("out/adds_test.rs")).unwrap();
    let attribute_of = |name: &str| {
        let before = &rust[..rust.find(&format!("fn {name}(")).unwrap()];
        before[before.rfind('}').map_or(0, |i| i + 1)..].lines().find(|l| l.starts_with("#[") && l.contains("test")).unwrap_or("").to_string()
    };
    assert_eq!(attribute_of("test_adds"), "#[cfg_attr(test, test)]", "{rust}");
    assert_eq!(attribute_of("test_alone"), "#[test]", "{rust}");
}
