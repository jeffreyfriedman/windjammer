//! `encoding.utf8_decode(bytes) -> Result<string, string>` is std's one bytes-to-string decode: valid UTF-8 is the
//! string, invalid UTF-8 is an `Err` that names the first bad byte (nothing is replaced, as in every other std decode).
//! The interpreter and the compiled program (linked against windjammer-runtime) print the same lines.
//! Slow: builds the runtime once per target dir.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

fn expected(src: &str) -> String {
    src.lines()
        .filter_map(|l| l.strip_prefix("// expect: "))
        .map(|l| format!("{l}\n"))
        .collect()
}

fn shared_target() -> PathBuf {
    std::env::var_os("WJ_STD_UTF8_TEST_TARGET")
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch::shared_cache_dir("std-utf8-target"))
}

#[test]
fn utf8_decode_is_the_same_interpreted_and_compiled() {
    let p =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/std_utf8_decode_programs/utf8_decode.wj");
    let want = expected(&std::fs::read_to_string(&p).unwrap());
    assert!(
        want.contains("err invalid utf-8"),
        "the program must cover invalid UTF-8:\n{want}"
    );
    let wj = env!("CARGO_BIN_EXE_wj");

    let interp = Command::new(wj)
        .args(["run", "--interpret"])
        .arg(&p)
        .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
        .output()
        .unwrap();
    assert!(
        interp.status.success(),
        "interpreter failed: {}",
        String::from_utf8_lossy(&interp.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&interp.stdout), want, "interpreter");

    let out = Scratch::new("std-utf8-decode");
    let st = Command::new(wj)
        .args(["build", "--no-cargo", "--no-lint", "-o"])
        .arg(&out)
        .arg(&p)
        .env("WJ_ALLOW_TOOLCHAIN_MISMATCH", "1")
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "wj build failed: {}",
        String::from_utf8_lossy(&st.stderr)
    );
    let run = Command::new("cargo")
        .args(["run", "-q"])
        .current_dir(&out)
        .env("CARGO_TARGET_DIR", shared_target())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "generated program failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), want, "compiled");
}
