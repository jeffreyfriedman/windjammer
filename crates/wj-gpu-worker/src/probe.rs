//! The contract probe (design §4): before a width is admitted, the device runs a fixed corpus of kernels and every
//! lane must equal `kir::eval_lane` bit for bit or be flagged; the plain lanes (moderate operands, normal results) must
//! not be flagged at all. Any mismatch, or any plain lane flagged, and the width stays on the CPU. Bit-exactness is
//! never traded for coverage: a device that passes most of the corpus is not admitted.
//!
//! The corpus targets what breaks exactness on real drivers: `a * b - c` contracted into an FMA, `(a + b) - a`
//! reassociated, the Veltkamp split folded away (the exact product the division and root depend on), flushed
//! subnormals, signed zeros, hard divisions and roots, and the rounding functions at halves. It runs through any
//! `run` function, so the probe itself is tested on the fake device on every OS.

use crate::device::{DeviceError, Output};
use crate::kir::{self, Buf, Data, EvalMode, FOp, Kernel, Op, Width};
use std::fmt;

/// One width's probe outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub kernels: usize,
    pub lanes: usize,
    /// Lanes whose value differs from the CPU's (not flagged).
    pub mismatches: usize,
    /// Plain lanes the device flagged.
    pub flagged_plain: usize,
    /// Kernels the device failed to run at all.
    pub errors: usize,
    /// The first failure, for the log.
    pub first: Option<String>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.kernels > 0 && self.mismatches == 0 && self.flagged_plain == 0 && self.errors == 0
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} ({} kernels, {} lanes, {} mismatches, {} plain lanes flagged, {} errors)", if self.passed() { "pass" } else { "fail" }, self.kernels, self.lanes, self.mismatches, self.flagged_plain, self.errors)?;
        if let Some(s) = &self.first {
            write!(f, ": first failure {s}")?;
        }
        Ok(())
    }
}

/// A probe kernel: its lanes, which of them are plain, and what it tests.
pub struct Case {
    pub what: &'static str,
    pub kernel: Kernel,
    pub plain: Vec<bool>,
}

fn rw(w: Width, x: f64) -> f64 {
    match w {
        Width::F32 => x as f32 as f64,
        Width::F64 => x,
    }
}

/// xorshift: a fixed corpus, the same on every machine.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// A moderate value: magnitude in [2^-8, 2^8), either sign.
    fn plain(&mut self, w: Width) -> f64 {
        let m = 1.0 + (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        let e = (self.next() % 16) as i32 - 8;
        let s = if self.next() & 1 == 0 { 1.0 } else { -1.0 };
        rw(w, s * m * 2f64.powi(e))
    }
}

/// The operand triples: plain ones first, then the edges (zeros, signed zeros, subnormal products, overflow,
/// infinities, NaN, exact cancellations, halves).
fn triples(w: Width) -> Vec<(f64, f64, f64, bool)> {
    let mut g = Rng(0x5851f42d4c957f2d);
    let mut v = Vec::new();
    for _ in 0..1024 {
        let (x, y) = (g.plain(w), g.plain(w));
        // z = x * y at the width: x * y - z is the rounding error, zero only without contraction
        v.push((x, y, rw(w, x * y), true));
    }
    for _ in 0..256 {
        let (x, y) = (g.plain(w), g.plain(w));
        let big = rw(w, x * 2f64.powi(if w == Width::F32 { 20 } else { 40 }));
        v.push((big, y, rw(w, -big), true)); // (big + y) - big: reassociation shows
    }
    for h in [0.5, 1.5, 2.5, -0.5, -1.5, -2.5, 0.49999997, 3.0, -3.0, 1e6 + 0.5] {
        v.push((rw(w, h), 1.0, 0.25, true));
    }
    let tiny = match w {
        Width::F32 => 2f64.powi(-70),
        Width::F64 => 2f64.powi(-600),
    };
    let huge = match w {
        Width::F32 => 2f64.powi(100),
        Width::F64 => 2f64.powi(900),
    };
    let edges = [
        (0.0, 0.0, 0.0),
        (-0.0, -0.0, -0.0),
        (-0.0, 0.0, 1.0),
        (0.0, -3.0, -0.0),
        (tiny, tiny, tiny),
        (-tiny, tiny, 0.0),
        (huge, huge, -huge),
        (f64::INFINITY, 1.0, 1.0),
        (f64::NEG_INFINITY, -1.0, 2.0),
        (f64::NAN, 1.0, 1.0),
        (1.0, 0.0, 1.0),
        (-1.0, 4.0, 0.0),
        (match w {
            Width::F32 => f32::MIN_POSITIVE as f64 / 4.0,
            Width::F64 => f64::MIN_POSITIVE / 4.0,
        }, 2.0, 1.0),
    ];
    for (x, y, z) in edges {
        v.push((rw(w, x), rw(w, y), rw(w, z), false));
    }
    v
}

/// The probe's kernels at width `w`: each reads x, y, z and stores one expression.
pub fn corpus(w: Width) -> Vec<Case> {
    let t = triples(w);
    let n = t.len();
    let col = |f: fn(&(f64, f64, f64, bool)) -> f64| Data::Float(t.iter().map(f).collect());
    let plain: Vec<bool> = t.iter().map(|x| x.3).collect();
    let split = match w {
        Width::F32 => 4097.0,
        Width::F64 => 134217729.0,
    };
    // ops 0, 1, 2 load x, y, z; 3 is the split constant; the expression follows; the last value is stored
    let exprs: Vec<(&'static str, Vec<Op>)> = vec![
        ("add", vec![Op::F(FOp::Add, 0, Some(1))]),
        ("sub", vec![Op::F(FOp::Sub, 0, Some(1))]),
        ("mul", vec![Op::F(FOp::Mul, 0, Some(1))]),
        ("div", vec![Op::F(FOp::Div, 0, Some(1))]),
        ("sqrt", vec![Op::F(FOp::Abs, 0, None), Op::F(FOp::Sqrt, 4, None)]),
        ("sqrt of a negative", vec![Op::F(FOp::Sqrt, 0, None)]),
        ("x * y - z (FMA contraction)", vec![Op::F(FOp::Mul, 0, Some(1)), Op::F(FOp::Sub, 4, Some(2))]),
        ("z + x * y (FMA contraction)", vec![Op::F(FOp::Mul, 0, Some(1)), Op::F(FOp::Add, 2, Some(4))]),
        ("(x + y) + z (reassociation)", vec![Op::F(FOp::Add, 0, Some(1)), Op::F(FOp::Add, 4, Some(2))]),
        ("x + 0 and x * 1", vec![Op::ConstF(0.0), Op::F(FOp::Add, 0, Some(4)), Op::ConstF(1.0), Op::F(FOp::Mul, 5, Some(6))]),
        ("x - x", vec![Op::F(FOp::Sub, 0, Some(0))]),
        // Veltkamp's split: t = C*x, s = t - x, hi = t - s, lo = x - hi; then (hi*y - x*y) + lo*y (an exact-product step)
        (
            "the split and exact product",
            vec![
                Op::F(FOp::Mul, 3, Some(0)),
                Op::F(FOp::Sub, 4, Some(0)),
                Op::F(FOp::Sub, 4, Some(5)),
                Op::F(FOp::Sub, 0, Some(6)),
                Op::F(FOp::Mul, 0, Some(1)),
                Op::F(FOp::Mul, 6, Some(1)),
                Op::F(FOp::Sub, 9, Some(8)),
                Op::F(FOp::Mul, 7, Some(1)),
                Op::F(FOp::Add, 10, Some(11)),
            ],
        ),
        ("floor", vec![Op::F(FOp::Floor, 0, None)]),
        ("ceil", vec![Op::F(FOp::Ceil, 0, None)]),
        ("trunc", vec![Op::F(FOp::Trunc, 0, None)]),
        ("round", vec![Op::F(FOp::Round, 0, None)]),
        ("min", vec![Op::F(FOp::Min, 0, Some(1))]),
        ("max", vec![Op::F(FOp::Max, 0, Some(2))]),
        ("neg abs copysign", vec![Op::F(FOp::Neg, 0, None), Op::F(FOp::Abs, 4, None), Op::F(FOp::Copysign, 5, Some(1))]),
        ("y / x then * x", vec![Op::F(FOp::Div, 1, Some(0)), Op::F(FOp::Mul, 4, Some(0))]),
    ];
    let mut cases: Vec<Case> = exprs
        .into_iter()
        .map(|(what, e)| {
            let mut ops = vec![Op::Load(0, 0), Op::Load(1, 0), Op::Load(2, 0), Op::ConstF(split)];
            ops.extend(e);
            ops.push(Op::Store(3, ops.len() as u32 - 1));
            let kernel = Kernel {
                width: w,
                lo: 0,
                n: n as u32,
                bufs: vec![
                    Buf { data: col(|x| x.0), written: false },
                    Buf { data: col(|x| x.1), written: false },
                    Buf { data: col(|x| x.2), written: false },
                    Buf { data: Data::Float(vec![0.0; n]), written: true },
                ],
                unis: vec![],
                ops,
            };
            // a plain lane whose CPU answer is not a normal or zero is not plain (the guard flags it, rightly)
            let want = expect(&kernel);
            let plain = plain.iter().zip(&want).map(|(p, x)| *p && (*x == 0.0 || is_normal(w, *x))).collect();
            Case { what, kernel, plain }
        })
        .collect();
    cases.push(read_back(w));
    cases
}

/// `y[i] = y[i] * 2^k` over a buffer that is both read and written: the load comes from the written buffer (the
/// device's own working copy), so a subnormal there must be flagged, never read as zero without a flag. Subnormal
/// lanes become normal products, which a flush-to-zero read would turn into zero.
fn read_back(w: Width) -> Case {
    let mut g = Rng(0x2545f4914f6cdd1d);
    let (k, sub) = match w {
        Width::F32 => (30, f32::MIN_POSITIVE as f64),
        Width::F64 => (100, f64::MIN_POSITIVE),
    };
    let mut y: Vec<f64> = (0..600).map(|_| g.plain(w)).collect();
    let mut plain = vec![true; y.len()];
    for x in [sub / 2.0, -sub / 4.0, sub / 1024.0, 0.0, -0.0, f64::INFINITY, f64::NAN] {
        y.push(rw(w, x));
        plain.push(false);
    }
    // the smallest subnormal of the width
    y.push(match w {
        Width::F32 => f32::from_bits(1) as f64,
        Width::F64 => f64::from_bits(1),
    });
    plain.push(false);
    let n = y.len();
    let ops = vec![Op::Load(0, 0), Op::ConstF(2f64.powi(k)), Op::F(FOp::Mul, 0, Some(1)), Op::Store(0, 2)];
    let kernel = Kernel { width: w, lo: 0, n: n as u32, bufs: vec![Buf { data: Data::Float(y), written: true }], unis: vec![], ops };
    let want = expect(&kernel);
    let plain = plain.iter().zip(&want).map(|(p, x)| *p && (*x == 0.0 || is_normal(w, *x))).collect();
    Case { what: "read back a written buffer", kernel, plain }
}

fn is_normal(w: Width, x: f64) -> bool {
    match w {
        Width::F32 => (x as f32).is_normal(),
        Width::F64 => x.is_normal(),
    }
}

/// The CPU's answer for the stored buffer's lanes.
fn expect(k: &Kernel) -> Vec<f64> {
    let mut out = kir::outputs(k);
    let mut s = kir::scratch();
    for l in 0..k.n {
        kir::eval_lane(k, l, &mut out, EvalMode::default(), &mut s);
    }
    out.pop().unwrap_or_default()
}

fn bits(w: Width, x: f64) -> u64 {
    match w {
        Width::F32 => (x as f32).to_bits() as u64,
        Width::F64 => x.to_bits(),
    }
}

/// Probe width `w` through `run`.
pub fn probe(w: Width, run: &mut dyn FnMut(&Kernel) -> Result<Output, DeviceError>) -> Report {
    let mut r = Report::default();
    for c in corpus(w) {
        r.kernels += 1;
        let want = expect(&c.kernel);
        let got = match run(&c.kernel) {
            Ok(o) => o,
            Err(e) => {
                r.errors += 1;
                r.first.get_or_insert_with(|| format!("{}: the device failed ({e:?})", c.what));
                continue;
            }
        };
        let Some(vals) = got.outs.first().filter(|v| v.len() == want.len()) else {
            r.errors += 1;
            r.first.get_or_insert_with(|| format!("{}: the device returned the wrong shape", c.what));
            continue;
        };
        let mut flagged = vec![false; want.len()];
        for f in &got.flags {
            if let Some(x) = flagged.get_mut(*f as usize) {
                *x = true;
            }
        }
        for (l, (g, e)) in vals.iter().zip(&want).enumerate() {
            r.lanes += 1;
            if flagged[l] {
                if c.plain[l] {
                    r.flagged_plain += 1;
                    r.first.get_or_insert_with(|| format!("{}: plain lane {l} flagged", c.what));
                }
            } else if bits(w, *g) != bits(w, *e) {
                r.mismatches += 1;
                r.first.get_or_insert_with(|| format!("{}: lane {l} gave {g:e}, the CPU {e:e}", c.what));
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{Admitted, Device};
    use crate::fake::{FakeDevice, Fault};
    use std::time::{Duration, Instant};

    fn on(dev: &mut FakeDevice, w: Width) -> Report {
        probe(w, &mut |k| dev.run(k, Instant::now() + Duration::from_secs(30)))
    }

    const BOTH: Admitted = Admitted { f32: true, f64: true };

    #[test]
    fn the_corpus_validates_and_has_plain_lanes_in_every_kernel() {
        for w in [Width::F32, Width::F64] {
            for c in corpus(w) {
                kir::validate(&c.kernel, &crate::caps::Caps::default()).unwrap_or_else(|e| panic!("{}: {e:?}", c.what));
                assert!(c.plain.iter().filter(|p| **p).count() > 500, "{}", c.what);
            }
        }
    }

    #[test]
    fn a_correct_device_passes_both_widths() {
        for w in [Width::F32, Width::F64] {
            let r = on(&mut FakeDevice::new(BOTH, Fault::None), w);
            assert!(r.passed(), "{w:?}: {r}");
        }
    }

    #[test]
    fn every_kind_of_wrong_device_fails() {
        for w in [Width::F32, Width::F64] {
            for f in [Fault::Ftz, Fault::CorruptLane(3), Fault::CorruptAfter(2), Fault::FlagEvery(5), Fault::LoseDevice] {
                let r = on(&mut FakeDevice::new(BOTH, f), w);
                assert!(!r.passed(), "{w:?} {f:?}: {r}");
            }
        }
        // a device that answers the edges wrongly but flags nothing: one wrong lane is enough
        let r = probe(Width::F32, &mut |k| {
            let mut o = FakeDevice::new(BOTH, Fault::None).run(k, Instant::now() + Duration::from_secs(30))?;
            let last = o.outs[0].len() - 1;
            o.outs[0][last] = 7.0;
            Ok(o)
        });
        assert_eq!(r.mismatches, r.kernels);
    }

    #[test]
    fn a_contracting_device_fails() {
        for w in [Width::F32, Width::F64] {
            let r = contracting(w);
            assert!(!r.passed() && r.mismatches > 100, "{w:?}: {r}");
        }
    }

    /// What an FMA would give for x * y - z: the exact rounding error instead of the rounded difference.
    fn contracting(w: Width) -> Report {
        probe(w, &mut |k| {
            let mut o = FakeDevice::new(BOTH, Fault::None).run(k, Instant::now() + Duration::from_secs(30))?;
            if k.ops.len() == 7 && matches!(k.ops[4], Op::F(FOp::Mul, 0, Some(1))) && matches!(k.ops[5], Op::F(FOp::Sub, 4, Some(2))) {
                if let (Data::Float(x), Data::Float(y), Data::Float(z)) = (&k.bufs[0].data, &k.bufs[1].data, &k.bufs[2].data) {
                    for (l, v) in o.outs[0].iter_mut().enumerate() {
                        *v = match w {
                            Width::F32 => (x[l] as f32).mul_add(y[l] as f32, -(z[l] as f32)) as f64,
                            Width::F64 => x[l].mul_add(y[l], -z[l]),
                        };
                    }
                }
            }
            Ok(o)
        })
    }

    #[test]
    fn a_flush_to_zero_device_reading_a_written_buffer_is_caught() {
        for w in [Width::F32, Width::F64] {
            let c = corpus(w).into_iter().find(|c| c.what == "read back a written buffer").expect("case");
            kir::validate(&c.kernel, &crate::caps::Caps::default()).expect("valid");
            // a correct device agrees with the CPU on every lane
            let ok = probe(w, &mut |k| FakeDevice::new(BOTH, Fault::None).run(k, Instant::now() + Duration::from_secs(30)));
            assert!(ok.passed(), "{w:?}: {ok}");
            // the flushing device reads the subnormal as zero and flags nothing: the probe sees the wrong lanes
            let mut dev = FakeDevice::new(BOTH, Fault::Ftz);
            let got = dev.run(&c.kernel, Instant::now() + Duration::from_secs(30)).expect("run");
            let want = expect(&c.kernel);
            let wrong = got.outs[0].iter().zip(&want).filter(|(g, e)| bits(w, **g) != bits(w, **e)).count();
            assert!(wrong >= 3 && got.flags.is_empty(), "{w:?}: {wrong} wrong lanes, {} flags", got.flags.len());
        }
    }
}
