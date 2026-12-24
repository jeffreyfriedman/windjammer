#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! Typed JSON (ADR-0027): `json.parse_string` decodes every JSON number to the correctly rounded f64, in both
//! engines. A Windjammer program decodes texts made from random f64 bit patterns (shortest, scientific and
//! 17-digit forms), random long digit strings and signed zeros, and compares the decoded value's bits with
//! bits the host computed with `str::parse::<f64>` (correctly rounded) and embedded in each document. Bits,
//! not `!=`: `-0.0 != 0.0` is false. The generator is seeded, so a failure names a reproducible text. The
//! fixed cases live in `tests/json_conformance/05_f64_roundtrip.wj`.

use std::fs;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// splitmix64.
struct Bits(u64);
impl Bits {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Texts of finite f64 values: three spellings of random bit patterns, then random digit strings.
fn texts(seed: u64, n: usize) -> Vec<String> {
    let mut rng = Bits(seed);
    // Signed zeros, written directly and reached by underflow: only a bit compare tells them apart.
    let mut out: Vec<String> = ["0.0", "-0.0", "0e0", "-0e-5", "1e-400", "-1e-400", "-2.4703282292062327e-324"]
        .map(String::from)
        .to_vec();
    while out.len() < 7 + 3 * n {
        let x = f64::from_bits(rng.next());
        if x.is_finite() {
            out.extend([format!("{x:?}"), format!("{x:e}"), format!("{x:.16e}")]);
        }
    }
    for _ in 0..n {
        let r = rng.next();
        let digits = 1 + (r % 25) as usize;
        let mut mantissa = String::new();
        let mut d = rng.next();
        for i in 0..digits {
            if i > 0 && i % 19 == 0 {
                d = rng.next();
            }
            mantissa.push(char::from(b'0' + (d % 10) as u8));
            d /= 10;
        }
        let exp = ((r >> 8) % 630) as i64 - 330;
        let sign = if (r >> 20) & 1 == 1 { "-" } else { "" };
        out.push(format!("{sign}{}.{}e{exp}", &mantissa[..1], &mantissa[1..]).replace(".e", "e"));
    }
    out
}

/// One JSON document per text: the number, and the bits the host decoded it to (as a decimal string).
fn documents(texts: &[String]) -> Vec<String> {
    texts.iter().map(|t| format!("{{\"v\":[{t}],\"b\":\"{}\"}}", t.parse::<f64>().unwrap().to_bits())).collect()
}

fn program(documents: &[String]) -> String {
    let list = documents.iter().map(|d| format!("\"{}\"", d.replace('"', "\\\""))).collect::<Vec<_>>().join(", ");
    format!(
        "use std::json\n\nstruct R {{\n    v: Vec<f64>,\n    b: string,\n}}\n\nfn main() {{\n    let docs: Vec<string> = [{list}]\n    let n = docs.len()\n    let mut bad = 0\n    for doc in docs {{\n        let r: Result<R, string> = json.parse_string(doc.clone())\n        match r {{\n            Ok(d) => {{\n                let got = d.v[0].to_bits()\n                if \"${{got}}\" != d.b {{\n                    if bad < 20 {{\n                        println(\"bad ${{doc}} decoded ${{d.v[0]}} bits ${{got}}\")\n                    }}\n                    bad += 1\n                }}\n            }}\n            Err(e) => {{\n                if bad < 20 {{\n                    println(\"err ${{doc}} ${{e}}\")\n                }}\n                bad += 1\n            }}\n        }}\n    }}\n    println(\"checked ${{n}} bad ${{bad}}\")\n}}\n"
    )
}

fn run(mode: &str, seed: u64, n: usize) {
    let texts = texts(seed, n);
    // Every text is a finite f64 on the host, whose bits are the expected answer; the program must report
    // exactly this many checks, so one that silently skipped documents could not pass.
    for t in &texts {
        assert!(t.parse::<f64>().unwrap().is_finite(), "{t}");
    }
    let d = tempfile::TempDir::new().unwrap();
    let f = d.path().join("f64_roundtrip_property.wj");
    fs::write(&f, program(&documents(&texts))).unwrap();
    let o = Command::new(WJ).args(["run", mode, "--no-lint"]).arg(&f).env("CARGO_BUILD_JOBS", "2").output().expect("spawn wj");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    let tail: Vec<&str> = err.lines().collect();
    assert_eq!(
        out,
        format!("checked {} bad 0\n", texts.len()),
        "{mode} (seed {seed:#x}, exit {:?}): decodes that are not correctly rounded (first 20 shown)\nstderr (tail):\n{}",
        o.status.code(),
        tail[tail.len().saturating_sub(15)..].join("\n")
    );
}

#[test]
fn interpreted_json_f64_decode_is_correctly_rounded_for_random_bit_patterns() {
    run("--interpret", 0xA8B7_F1D0_0000_0001, 2000);
}

#[test]
fn compiled_json_f64_decode_is_correctly_rounded_for_random_bit_patterns() {
    if Command::new("cargo").arg("--version").output().is_err() {
        eprintln!("SKIPPED: cargo unavailable");
        return;
    }
    run("--compiled", 0xA8B7_F1D0_0000_0002, 500);
}
