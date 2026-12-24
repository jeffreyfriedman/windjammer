//! Reprint gate for the GPU offload's exact-arithmetic helpers (design interp-gpu-offload-a1.md §5 S1): the checked-in
//! `crates/wj-gpu-worker/src/lower/exact.wgsl` that the worker embeds must be exactly what the WJSL printer makes of
//! `exact.wjsl`, so the helpers have one source. On a mismatch the test prints the printer's output; regenerate with
//! `wj build --target wgsl crates/wj-gpu-worker/src/lower/exact.wjsl -o <dir>` and copy the result over exact.wgsl.

use std::path::Path;

#[test]
fn exact_wgsl_matches_wjsl() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/wj-gpu-worker/src/lower");
    let printed = windjammer::wjsl::transpile_wjsl_file(&dir.join("exact.wjsl"))
        .expect("exact.wjsl transpiles");
    let checked_in =
        std::fs::read_to_string(dir.join("exact.wgsl")).expect("exact.wgsl is readable");
    let norm = |s: &str| s.replace("\r\n", "\n").trim_end().to_string();
    if norm(&printed) != norm(&checked_in) {
        let first = norm(&printed)
            .lines()
            .zip(norm(&checked_in).lines())
            .position(|(a, b)| a != b)
            .map(|i| i + 1);
        panic!(
            "exact.wgsl is stale (first differing line {first:?}); the printer's output:\n{printed}"
        );
    }
}
