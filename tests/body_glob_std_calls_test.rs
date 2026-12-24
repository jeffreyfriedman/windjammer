//! `use X::*` inside a function, judged by the check on std paths (`check::std_calls`): the glob's own path is not looked up
//! through the glob itself. An enum's variants made `wj` stop without a word (exit status 101), and a crate's or module's
//! glob was refused as "import chain too deep".

use std::path::Path;
use std::process::{Command, Stdio};
use windjammer::check::check_sources;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn errors(files: &[(&str, &str)]) -> Vec<String> {
    let files: Vec<_> = files.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
    check_sources(Path::new("."), &files).into_iter().filter(|d| d.is_error()).map(|d| format!("{} {}", d.code, d.message)).collect()
}

const WAY: &str = "enum Way { Up, Down }\n\nfn way(w: Way) -> int {\n    use Way::*\n    match w {\n        Up => 1,\n        Down => 2,\n    }\n}\n\nfn main() { println(\"${way(Way::Up)} ${way(Way::Down)}\") }\n";

#[test]
fn an_enums_variants_imported_in_a_function() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("main.wj");
    std::fs::write(&file, WAY).unwrap();
    for engine in ["--interpret", "--compiled"] {
        let o = Command::new(WJ).args(["run", engine, "--no-lint"]).arg(&file).current_dir(tmp.path()).stdin(Stdio::null()).output().unwrap();
        let said = format!("{engine}: {:?}\n{}{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).ends_with("1 2\n"), "{said}");
    }
}

const GEO: &str = "pub fn far(n: int) -> int { n * 10 }\npub fn low(n: int) -> int { n }\n";
const LOW: &str = "pub fn low(n: int) -> int { n - 1 }\n";

fn body(uses: &str, call: &str) -> Vec<String> {
    let main = format!("mod geo\nmod low\nuse std::fs\n\nfn main() {{\n{uses}\n    {call}\n}}\n");
    let found = errors(&[("main.wj", &main), ("geo.wj", GEO), ("low.wj", LOW)]);
    // whether the glob's own names are known is for other checks: here only what the std check says
    found.into_iter().filter(|e| e.starts_with("WJ0006") || e.contains("no_such_name")).collect()
}

#[test]
fn a_glob_in_a_function_is_not_a_chain_of_itself() {
    let none: Vec<String> = Vec::new();
    assert_eq!(body("    use geo::*", "far(1)"), none);
    assert_eq!(body("    use geo::*\n    use low::*", "far(1)"), none);
    assert_eq!(body("    use low::*\n    use std::math::*\n    use geo::*", "low::low(2)"), none);
    assert_eq!(body("    use strsim::*", "levenshtein(\"a\", \"b\")"), none);
}

/// What std does not declare is refused beside a glob of anything else too.
#[test]
fn a_std_path_is_judged_beside_a_glob() {
    for uses in ["", "    use geo::*", "    use strsim::*", "    use geo::*\n    use low::*\n    use strsim::*"] {
        let found = body(uses, "fs::no_such_name(\"a\")");
        assert!(found.iter().any(|e| e.contains("no_such_name")), "{uses}: {found:?}");
    }
}
