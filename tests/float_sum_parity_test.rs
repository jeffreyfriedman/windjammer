//! The std float `sum()` contract (std/rust_core.wji, crates/windjammer-runtime/src/float_sum.rs): the exact sum of
//! the elements rounded once to the element type, the same on every tier.
//!
//! * Every program of `tests/float_sum_parity` prints result bits; the tree walker, the resolved engine, the resolved
//!   engine with every loop eager in machine code (`WJ_JIT_LOOP_HOT=0`) and the COMPILED Rust program
//!   (`wj build --no-cargo` + rustc) must print exactly the program's `.expected` file. The expected bits were derived
//!   from exact rational arithmetic, not from any tier.
//! * Seeded random sequences (f64 and f32) are checked against a test-only reference: the exact sum as a big integer
//!   in units of the least subnormal, converted with round to nearest, ties to even.

#[path = "common/scratch.rs"]
mod scratch;
#[path = "../crates/windjammer-runtime/src/float_sum.rs"]
mod float_sum;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn programs() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/float_sum_parity");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wj")).collect();
    v.sort();
    v
}

fn interpreted(p: &Path, engine: &str, loop_hot: Option<&str>) -> String {
    let mut c = Command::new(WJ);
    c.env_remove("WJ_JIT_LOOP_HOT");
    if let Some(h) = loop_hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    let o = c.args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(p).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{} ({engine}): {}{}", p.display(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into()
}

fn compiled(p: &Path) -> String {
    let scratch = Scratch::new("floatsum");
    let out = scratch.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let b = Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(&out).arg(p).output().unwrap();
    assert!(b.status.success(), "wj build {}: {}", p.display(), String::from_utf8_lossy(&b.stderr));
    let rs = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|f| f.extension().is_some_and(|e| e == "rs")).expect("no .rs emitted");
    let src = std::fs::read_to_string(&rs).unwrap();
    // the program's own code (before the inlined runtime modules) calls the runtime helper, never Rust's `Sum`
    let program = src.split("#[allow(dead_code, clippy::all)]\nmod ").next().unwrap();
    assert!(src.contains("mod wj_float_sum {") && program.contains("WjSumProbe(") && !program.contains(".sum()") && !program.contains(".sum::<"), "{}: the compiled sum must call the runtime helper:\n{program}", p.display());
    let bin = scratch.join("prog");
    let r = Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs).output().unwrap();
    assert!(r.status.success(), "rustc rejected {}: {}", p.display(), String::from_utf8_lossy(&r.stderr));
    let run = Command::new(&bin).output().unwrap();
    assert!(run.status.success(), "{} (compiled) failed", p.display());
    String::from_utf8_lossy(&run.stdout).into()
}

/// The first line where `got` differs from `want`, for a readable failure.
fn first_difference(got: &str, want: &str) -> String {
    for (g, w) in got.lines().zip(want.lines()) {
        if g != w {
            return format!("got `{g}`, want `{w}`");
        }
    }
    format!("{} lines, want {}", got.lines().count(), want.lines().count())
}

#[test]
fn float_sum_programs_print_the_expected_bits_in_every_engine_and_compiled_rust() {
    let progs = programs();
    assert!(progs.len() >= 2);
    for p in progs {
        let want = std::fs::read_to_string(p.with_extension("expected")).unwrap();
        for (tier, got) in [
            ("walker", interpreted(&p, "walker", None)),
            ("resolved", interpreted(&p, "resolved", None)),
            ("eager machine code", interpreted(&p, "resolved", Some("0"))),
            ("compiled Rust", compiled(&p)),
        ] {
            assert!(got == want, "{} ({tier}): {}", p.display(), first_difference(&got, &want));
        }
    }
}

/// Exact reference: a sign-magnitude big integer (little-endian u64 digits) in units of the least subnormal.
#[derive(Clone, Default)]
struct Big {
    neg: bool,
    mag: Vec<u64>,
}

fn mag_cmp(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    for i in (0..n).rev() {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

fn mag_add(a: &mut Vec<u64>, b: &[u64]) {
    if a.len() < b.len() {
        a.resize(b.len(), 0);
    }
    let mut carry = 0u128;
    for i in 0..a.len() {
        let t = a[i] as u128 + b.get(i).copied().unwrap_or(0) as u128 + carry;
        a[i] = t as u64;
        carry = t >> 64;
    }
    if carry != 0 {
        a.push(carry as u64);
    }
}

/// `a - b` for `a >= b`.
fn mag_sub(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut r = a.to_vec();
    let mut borrow = 0i128;
    for (i, d) in r.iter_mut().enumerate() {
        let t = *d as i128 - b.get(i).copied().unwrap_or(0) as i128 - borrow;
        borrow = (t < 0) as i128;
        *d = t.rem_euclid(1 << 64) as u64;
    }
    r
}

impl Big {
    /// Add `±m * 2^q`.
    fn add(&mut self, neg: bool, m: u64, q: u32) {
        let mut t = vec![0u64; (q / 64) as usize + 2];
        let w = (m as u128) << (q % 64);
        t[(q / 64) as usize] = w as u64;
        t[(q / 64) as usize + 1] = (w >> 64) as u64;
        if self.neg == neg || self.mag.iter().all(|&d| d == 0) {
            if self.mag.iter().all(|&d| d == 0) {
                self.neg = neg;
            }
            mag_add(&mut self.mag, &t);
        } else if mag_cmp(&self.mag, &t).is_ge() {
            self.mag = mag_sub(&self.mag, &t);
        } else {
            self.mag = mag_sub(&t, &self.mag);
            self.neg = neg;
        }
    }

    fn bit(&self, i: u64) -> bool {
        self.mag.get((i / 64) as usize).is_some_and(|d| d >> (i % 64) & 1 == 1)
    }

    fn bit_len(&self) -> u64 {
        for i in (0..self.mag.len()).rev() {
            if self.mag[i] != 0 {
                return 64 * i as u64 + 64 - self.mag[i].leading_zeros() as u64;
            }
        }
        0
    }

    /// Round to `p` significand bits at a least exponent of 0 (the least subnormal) and encode: the bit pattern
    /// without sign, saturated to `inf` (`exp_max << (p - 1)`). `None` for zero.
    fn encode(&self, p: u32, exp_max: u64) -> Option<u64> {
        let n = self.bit_len();
        if n == 0 {
            return None;
        }
        let sh = n.saturating_sub(p as u64);
        let mut m = 0u64;
        for i in (sh..n).rev() {
            m = m << 1 | self.bit(i) as u64;
        }
        let mut sh = sh;
        if sh > 0 {
            let half = self.bit(sh - 1);
            let below = (0..sh - 1).any(|i| self.bit(i));
            if half && (below || m & 1 == 1) {
                m += 1;
                if m == 1 << p {
                    m >>= 1;
                    sh += 1;
                }
            }
        }
        let bits = if m < 1 << (p - 1) { m } else { ((sh + 1) << (p - 1)) | (m - (1 << (p - 1))) };
        Some(bits.min(exp_max << (p - 1)))
    }
}

/// The reference `sum()` of finite f64 elements.
fn reference_f64(xs: &[f64]) -> u64 {
    let mut b = Big::default();
    for &x in xs {
        let bits = x.to_bits();
        let field = (bits >> 52 & 0x7ff) as u32;
        let frac = bits & ((1 << 52) - 1);
        let (m, q) = if field == 0 { (frac, 0) } else { (frac | 1 << 52, field - 1) };
        b.add(bits >> 63 == 1, m, q);
    }
    match b.encode(53, 0x7ff) {
        None if xs.iter().all(|x| x.to_bits() == 1 << 63) => 1 << 63,
        None => 0,
        Some(mag) => mag | (b.neg as u64) << 63,
    }
}

/// The reference `sum()` of finite f32 elements.
fn reference_f32(xs: &[f32]) -> u32 {
    let mut b = Big::default();
    for &x in xs {
        let bits = x.to_bits();
        let field = bits >> 23 & 0xff;
        let frac = (bits & ((1 << 23) - 1)) as u64;
        let (m, q) = if field == 0 { (frac, 0) } else { (frac | 1 << 23, field - 1) };
        b.add(bits >> 31 == 1, m, q);
    }
    match b.encode(24, 0xff) {
        None if xs.iter().all(|x| x.to_bits() == 1 << 31) => 1 << 31,
        None => 0,
        Some(mag) => mag as u32 | (b.neg as u32) << 31,
    }
}

/// splitmix64: a fixed, seeded generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A finite element: exponents near a per-sequence center (so the terms overlap and cancel), sometimes anywhere,
/// sometimes subnormal or zero, and sometimes the negation of an earlier element.
fn element(r: &mut Rng, field_max: u64, frac_bits: u32, center: u64, earlier: &[u64]) -> u64 {
    let sign = r.below(2) * sign_bit(frac_bits);
    let frac = r.next() & ((1 << frac_bits) - 1);
    let frac = match r.below(4) {
        0 => frac & !((1 << (frac_bits / 2)) - 1),
        _ => frac,
    };
    let field = match r.below(16) {
        0 => 0,
        1 => r.below(field_max),
        2 => field_max - 1 - r.below(3),
        _ => (center + r.below(60)).saturating_sub(30).clamp(1, field_max - 1),
    };
    match r.below(10) {
        0 if !earlier.is_empty() => earlier[r.below(earlier.len() as u64) as usize] ^ sign_bit(frac_bits),
        1 => sign,
        _ => sign | field << frac_bits | frac,
    }
}

fn sign_bit(frac_bits: u32) -> u64 {
    if frac_bits == 52 {
        1 << 63
    } else {
        1 << 31
    }
}

#[test]
fn float_sum_matches_the_exact_reference_on_seeded_random_f64_sequences() {
    let mut r = Rng(0x5eed_f64);
    for case in 0..4000 {
        let center = if case % 8 == 0 { 0x7fe } else { r.below(0x7ff) };
        let n = r.below(40) as usize;
        let mut raw: Vec<u64> = Vec::new();
        for _ in 0..n {
            let e = element(&mut r, 0x7ff, 52, center, &raw);
            raw.push(e);
        }
        let xs: Vec<f64> = raw.iter().map(|&b| f64::from_bits(b)).collect();
        let want = reference_f64(&xs);
        let got = float_sum::sum_f64(xs.iter().copied()).to_bits();
        assert_eq!(got, want, "case {case}: {xs:?}: got {got:016x}, want {want:016x}");
        let rev = float_sum::sum_f64(xs.iter().rev().copied()).to_bits();
        assert_eq!(rev, want, "case {case} reversed: {xs:?}");
    }
}

#[test]
fn float_sum_matches_the_exact_reference_on_seeded_random_f32_sequences() {
    let mut r = Rng(0x5eed_f32);
    for case in 0..4000 {
        let center = if case % 8 == 0 { 0xfe } else { r.below(0xff) };
        let n = r.below(40) as usize;
        let mut raw: Vec<u64> = Vec::new();
        for _ in 0..n {
            let e = element(&mut r, 0xff, 23, center, &raw);
            raw.push(e);
        }
        let xs: Vec<f32> = raw.iter().map(|&b| f32::from_bits(b as u32)).collect();
        let want = reference_f32(&xs);
        let got = float_sum::sum_f32(xs.iter().copied()).to_bits();
        assert_eq!(got, want, "case {case}: {xs:?}: got {got:08x}, want {want:08x}");
        let rev = float_sum::sum_f32(xs.iter().rev().copied()).to_bits();
        assert_eq!(rev, want, "case {case} reversed: {xs:?}");
    }
}

#[test]
fn the_exact_reference_rounds_known_cases() {
    // the reference itself: 0.1 + 0.2 is 0.30000000000000004, a tie rounds to even, MAX + MAX overflows
    assert_eq!(reference_f64(&[0.1, 0.2]), (0.1f64 + 0.2).to_bits());
    assert_eq!(reference_f64(&[1.0, f64::from_bits(0x3ca0_0000_0000_0000)]), 1f64.to_bits());
    assert_eq!(reference_f64(&[f64::MAX, f64::MAX]), f64::INFINITY.to_bits());
    assert_eq!(reference_f64(&[f64::MAX, f64::MAX, -f64::MAX]), f64::MAX.to_bits());
    assert_eq!(reference_f64(&[]), (-0.0f64).to_bits());
    assert_eq!(reference_f32(&[1e8, 1.0, -1e8]), 1f32.to_bits());
    assert_eq!(reference_f32(&[0.1, 0.2]), (0.1f32 + 0.2).to_bits());
}
