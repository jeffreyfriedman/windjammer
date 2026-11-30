use std::process::Command;

fn compile_wj_to_rs(source: &str) -> (bool, String, String) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let input = dir.path().join("test.wj");
    std::fs::write(&input, source).expect("write test.wj");
    let output = dir.path().join("output");
    std::fs::create_dir_all(&output).expect("create output dir");

    let result = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["build", input.to_str().unwrap(), "--no-cargo", "-o"])
        .arg(output.to_str().unwrap())
        .output()
        .expect("run wj");

    let success = result.status.success();
    let stderr = String::from_utf8_lossy(&result.stderr).to_string();

    let generated = if success {
        let rs_path = output.join("test.rs");
        std::fs::read_to_string(&rs_path).unwrap_or_default()
    } else {
        String::new()
    };

    (success, generated, stderr)
}

/// Eco CI (wj-wav): `assert_eq(samples[1], 2.0 / 32768.0)` with `samples: Vec<f32>`. Constant folding replaced the
/// division by a fresh literal that lost the solver's f32 width, so rustc saw an f64 literal against an f32.
#[test]
fn test_folded_float_literal_keeps_f32_width_in_assert_eq() {
    let source = r#"
fn get() -> Result<Vec<f32>, string> {
    Ok([1.0, 0.00006103515625])
}
fn main() {
    let samples = get() ?? []
    assert_eq(samples.len(), 2)
    assert_eq(samples[1], 2.0 / 32768.0)
}
"#;
    let (ok, rs, stderr) = compile_wj_to_rs(source);
    assert!(ok, "build failed: {stderr}");
    assert!(
        rs.contains("assert_eq!(samples[1], 0.00006103515625_f32)"),
        "folded literal must be f32:\n{rs}"
    );
}
