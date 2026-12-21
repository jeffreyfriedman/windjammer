//! `String::from_utf8` and `String::from_utf8_lossy` are gone (ADR-0039, one way): `encoding::utf8_decode` is the one
//! bytes-to-string decode. Using either is `WJ0002` that names the replacement, in `wj check`, `wj run --interpret`, `wj
//! build` and `wj run --compiled` (rustc's std still has both, so the compiled path refuses them itself);
//! `wj fix` and `wj check --fix` rewrite the strict form (and add the import); the lossy form has no equivalent
//! (nothing is replaced in a std decode), so it is reported and left for the author.

use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const STRICT: &str = "use std::fs\n\nfn main() {\n    let bytes: Vec<u8> = [104, 105]\n    match String::from_utf8(bytes) {\n        Ok(s) => println(\"ok ${s}\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n}\n";
const DOTTED: &str = "fn main() {\n    let bytes: Vec<u8> = [104, 105]\n    let r = String.from_utf8(bytes)\n    println(\"${r.is_ok()}\")\n}\n";
const LOSSY: &str = "fn main() {\n    let bytes: Vec<u8> = [104, 255, 105]\n    println(String::from_utf8_lossy(bytes))\n}\n";

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn write(dir: &TempDir, name: &str, src: &str) -> std::path::PathBuf {
    let f = dir.path().join(name);
    fs::write(&f, src).unwrap();
    f
}

/// A compiled build reads the program without `wj check`, and rustc's std still has `String::from_utf8`: the build
/// refuses the removed spelling itself, so the two engines never disagree on it.
#[test]
fn removed_decodes_are_refused_by_wj_build_and_compiled_runs() {
    let dir = TempDir::new().unwrap();
    for (name, src, call) in [
        ("strict.wj", STRICT, "from_utf8"),
        ("dotted.wj", DOTTED, "from_utf8"),
    ] {
        let f = write(&dir, name, src);
        let out = dir.path().join(format!("{name}.out"));
        let build = vec![
            "build".to_string(),
            f.display().to_string(),
            "-o".to_string(),
            out.display().to_string(),
            "--check".to_string(),
        ];
        let run = vec![
            "run".to_string(),
            "--compiled".to_string(),
            f.display().to_string(),
        ];
        for args in [build, run] {
            let o = Command::new(WJ)
                .args(&args)
                .env("CARGO_TARGET_DIR", dir.path().join("target"))
                .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
                .output()
                .unwrap();
            let t = text(&o);
            assert!(
                !o.status.success() && !t.contains("ok hi") && !t.contains("true"),
                "{name} {:?} must be refused:\n{t}",
                &args[..2]
            );
            assert!(
                t.contains("WJ0002") && t.contains(call) && t.contains("encoding::utf8_decode"),
                "{name} {:?} names the fix:\n{t}",
                &args[..2]
            );
        }
    }
}

#[test]
fn removed_decodes_are_errors_that_name_utf8_decode_in_check_and_interpreter() {
    let dir = TempDir::new().unwrap();
    for (name, src, call) in [
        ("strict.wj", STRICT, "from_utf8"),
        ("dotted.wj", DOTTED, "from_utf8"),
        ("lossy.wj", LOSSY, "from_utf8_lossy"),
    ] {
        let f = write(&dir, name, src);
        for args in [vec!["check"], vec!["run", "--interpret"]] {
            let o = Command::new(WJ)
                .args(&args)
                .arg(&f)
                .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
                .output()
                .unwrap();
            let t = text(&o);
            assert!(
                !o.status.success(),
                "{name} {args:?} must be rejected:\n{t}"
            );
            assert!(
                t.contains("WJ0002") && t.contains(call) && t.contains("encoding::utf8_decode"),
                "{name} {args:?} names the fix:\n{t}"
            );
        }
    }
}

#[test]
fn wj_fix_and_check_fix_rewrite_the_strict_decode_the_same_way_and_the_result_runs() {
    let dir = TempDir::new().unwrap();
    let a = write(&dir, "a.wj", STRICT);
    let b = write(&dir, "b.wj", STRICT);
    let fixed = Command::new(WJ).args(["fix"]).arg(&a).output().unwrap();
    assert!(fixed.status.success(), "{}", text(&fixed));
    Command::new(WJ)
        .args(["check", "--fix"])
        .arg(&b)
        .output()
        .unwrap();
    let (ta, tb) = (
        fs::read_to_string(&a).unwrap(),
        fs::read_to_string(&b).unwrap(),
    );
    assert!(
        ta.contains("match encoding.utf8_decode(bytes)") && ta.contains("use std::encoding\n"),
        "wj fix: {ta}"
    );
    assert!(!ta.contains("from_utf8"), "wj fix: {ta}");
    assert_eq!(ta, tb, "wj check --fix and wj fix agree");
    let again = Command::new(WJ)
        .args(["fix", "--check"])
        .arg(&a)
        .output()
        .unwrap();
    assert!(
        again.status.success(),
        "a second run changes nothing: {}",
        text(&again)
    );
    let run = Command::new(WJ)
        .args(["run", "--interpret"])
        .arg(&a)
        .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).trim() == "ok hi",
        "{}",
        text(&run)
    );
}

#[test]
fn the_lossy_decode_is_reported_and_never_rewritten() {
    let dir = TempDir::new().unwrap();
    let f = write(&dir, "lossy.wj", LOSSY);
    let o = Command::new(WJ)
        .args(["check", "--error-format", "agent"])
        .arg(&f)
        .output()
        .unwrap();
    assert!(
        text(&o).contains("no lossy form"),
        "the hint says why there is no rewrite:\n{}",
        text(&o)
    );
    Command::new(WJ).args(["fix"]).arg(&f).output().unwrap();
    Command::new(WJ)
        .args(["check", "--fix"])
        .arg(&f)
        .output()
        .unwrap();
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        LOSSY,
        "no rewrite can keep the replacement characters"
    );
}

/// The interpreter has no builtin behind either spelling: the diagnostic is not the only thing keeping them out.
#[test]
fn the_interpreter_registry_has_no_string_decode_builtins() {
    let registry = windjammer::interpreter::builtins::Registry::standard();
    for name in [
        "String::from_utf8",
        "String::from_utf8_lossy",
        "string::from_utf8",
        "string::from_utf8_lossy",
    ] {
        assert!(
            !registry.has_function(name),
            "`{name}` is registered in the interpreter: encoding::utf8_decode is the one decode"
        );
    }
    assert!(
        registry.has_function("encoding::utf8_decode"),
        "the one decode is registered"
    );
}
