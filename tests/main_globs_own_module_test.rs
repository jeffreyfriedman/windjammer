//! `main.wj` that declares a module and imports all of it (`mod extra`, `use extra::*`). In the generated Rust the module
//! is part of the package's lib, and the bin takes it from there, so each name has one meaning. Loose files and `src/`.

use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const EXTRA: &str = "pub struct P { n: int }\n\npub fn two(p: P) -> int { p.n + 1 }\n\npub fn make() -> P { P { n: 1 } }\n";
const OTHER: &str = "use crate::extra::P\n\npub struct Q { m: int }\n\npub fn q(p: P) -> int { p.n * 10 }\n";
const MAIN: &str = r#"mod extra
mod other
use extra::*
use crate::other::Q

fn main() {
    println("${two(make())} ${two(P { n: 4 })} ${Q { m: 3 }.m} ${other::q(make())}")
}
"#;

// Must-fail: let `own_modules_from_lib` return `body` and both compiled runs are refused: "`two` is ambiguous" (WJ0099).
#[test]
fn a_main_file_imports_all_of_its_own_module() {
    for folder in ["", "src"] {
        let d = TempDir::new().expect("tempdir");
        let at = d.path().join(folder);
        std::fs::create_dir_all(&at).expect("mkdir");
        std::fs::write(d.path().join("wj.toml"), "[package]\nname = \"globber\"\nversion = \"0.1.0\"\n").expect("write");
        for (name, text) in [("extra.wj", EXTRA), ("other.wj", OTHER), ("main.wj", MAIN)] {
            std::fs::write(at.join(name), text).expect("write");
        }
        for engine in ["--interpret", "--compiled"] {
            let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(at.join("main.wj")).current_dir(d.path()).output().expect("wj");
            assert!(o.status.success(), "{folder} {engine}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            assert_eq!(String::from_utf8_lossy(&o.stdout), "2 5 3 10\n", "{folder} {engine}");
        }
    }
}
