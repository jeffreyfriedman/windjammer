//! The independent reference for the wj-float gate. It shares no code with the crate: a format's values are decoded
//! with f64 arithmetic, and rounding is a search in the sorted table of every finite value of the target format,
//! comparing against the exact f64 midpoint of the two neighbors. Arithmetic is done once in f64 and rounded once
//! here; for binary16 and bfloat16 add, sub, mul, div and sqrt that single rounding is the correctly rounded result
//! (53 >= 2 * 11 + 2).
#![allow(dead_code)]

use wj_float::Rounding;

/// A format as the reference sees it.
#[derive(Clone, Copy)]
pub struct Spec {
    pub exp_bits: u32,
    pub man_bits: u32,
    /// No infinities; the only NaN is the all-ones pattern (OCP E4M3).
    pub finite_only: bool,
}

pub const F16: Spec = Spec {
    exp_bits: 5,
    man_bits: 10,
    finite_only: false,
};
pub const BF16: Spec = Spec {
    exp_bits: 8,
    man_bits: 7,
    finite_only: false,
};
pub const E4M3: Spec = Spec {
    exp_bits: 4,
    man_bits: 3,
    finite_only: true,
};
pub const E5M2: Spec = Spec {
    exp_bits: 5,
    man_bits: 2,
    finite_only: false,
};

/// 2^k as an f64, built from its bits (exact for -1022 <= k <= 1023).
pub fn pow2(k: i32) -> f64 {
    assert!((-1022..=1023).contains(&k));
    f64::from_bits(((k + 1023) as u64) << 52)
}

impl Spec {
    pub fn width(self) -> u32 {
        1 + self.exp_bits + self.man_bits
    }
    pub fn count(self) -> u32 {
        1 << self.width()
    }
    pub fn sign_bit(self) -> u32 {
        1 << (self.exp_bits + self.man_bits)
    }
    pub fn quiet_bit(self) -> u32 {
        1 << (self.man_bits - 1)
    }
    fn field_max(self) -> u32 {
        (1 << self.exp_bits) - 1
    }
    fn bias(self) -> i32 {
        (1 << (self.exp_bits - 1)) - 1
    }
    pub fn is_nan(self, bits: u32) -> bool {
        let field = (bits >> self.man_bits) & self.field_max();
        let man = bits & ((1 << self.man_bits) - 1);
        if self.finite_only {
            field == self.field_max() && man == (1 << self.man_bits) - 1
        } else {
            field == self.field_max() && man != 0
        }
    }
    pub fn default_nan(self) -> u32 {
        if self.finite_only {
            (self.field_max() << self.man_bits) | ((1 << self.man_bits) - 1)
        } else {
            (self.field_max() << self.man_bits) | self.quiet_bit()
        }
    }
    pub fn quiet(self, bits: u32) -> u32 {
        if self.finite_only {
            bits
        } else {
            bits | self.quiet_bit()
        }
    }

    /// The value of a non-NaN pattern, from the IEEE definition, in f64 arithmetic.
    pub fn decode(self, bits: u32) -> f64 {
        assert!(!self.is_nan(bits), "decode of a NaN");
        let negative = bits & self.sign_bit() != 0;
        let field = (bits >> self.man_bits) & self.field_max();
        let man = (bits & ((1 << self.man_bits) - 1)) as f64;
        let magnitude = if !self.finite_only && field == self.field_max() {
            f64::INFINITY
        } else if field == 0 {
            man * pow2(1 - self.bias() - self.man_bits as i32)
        } else {
            (man + pow2(self.man_bits as i32))
                * pow2(field as i32 - self.bias() - self.man_bits as i32)
        };
        if negative {
            -magnitude
        } else {
            magnitude
        }
    }

    /// Every non-negative finite value in increasing order with its bits, then one sentinel: the next value the
    /// exponent range would give (2^(emax+1) for IEEE formats, 480 for E4M3) carrying the overflow pattern
    /// (infinity, or E4M3's NaN). The sentinel's mantissa parity is what ties-to-even needs at the top.
    pub fn table(self) -> Vec<(f64, u32)> {
        let mut t: Vec<(f64, u32)> = (0..self.sign_bit())
            .filter(|&b| !self.is_nan(b) && self.decode(b).is_finite())
            .map(|b| (self.decode(b), b))
            .collect();
        t.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let (top, top_bits) = *t.last().unwrap();
        let ulp = top - t[t.len() - 2].0;
        let overflow_bits = if self.finite_only {
            self.default_nan()
        } else {
            self.field_max() << self.man_bits
        };
        assert_eq!(
            top_bits + 1,
            overflow_bits,
            "the overflow pattern follows the largest finite one"
        );
        t.push((top + ulp, overflow_bits));
        t
    }
}

/// A rounding oracle for one target format.
pub struct Oracle {
    pub spec: Spec,
    table: Vec<(f64, u32)>,
}

impl Oracle {
    pub fn new(spec: Spec) -> Oracle {
        Oracle {
            spec,
            table: spec.table(),
        }
    }

    fn max_finite_bits(&self) -> u32 {
        self.table[self.table.len() - 2].1
    }

    /// Round a non-NaN f64 into the format with the given rounding.
    pub fn round(&self, x: f64, mode: Rounding) -> u32 {
        assert!(!x.is_nan());
        let sign = if x.is_sign_negative() {
            self.spec.sign_bit()
        } else {
            0
        };
        let a = x.abs();
        let sentinel = self.table.len() - 1;
        let overflow = |mode: Rounding| match mode {
            Rounding::TowardZero => self.max_finite_bits(),
            _ => self.table[sentinel].1,
        };
        if a.is_infinite() {
            // Exact under every rounding: infinity, or E4M3's NaN.
            return sign | self.table[sentinel].1;
        }
        if a >= self.table[sentinel].0 {
            return sign | overflow(mode);
        }
        // The largest table value <= a, and the next one.
        let i = self.table.partition_point(|&(v, _)| v <= a) - 1;
        let (lo, lo_bits) = self.table[i];
        let (hi, hi_bits) = self.table[i + 1];
        let pick_hi = |hi_bits: u32| {
            if i + 1 == sentinel {
                overflow(Rounding::NearestEven)
            } else {
                hi_bits
            }
        };
        if a == lo {
            return sign | lo_bits;
        }
        let bits = match mode {
            Rounding::TowardZero => lo_bits,
            Rounding::NearestEven => {
                let mid = lo + (hi - lo) / 2.0; // exact: the neighbors have at most 12 significant bits
                if a < mid || (a == mid && lo_bits % 2 == 0) {
                    lo_bits
                } else {
                    pick_hi(hi_bits)
                }
            }
            Rounding::Stochastic(r) => {
                let frac = (a - lo) / (hi - lo); // both exact: a and lo are within one ulp, hi - lo is a power of 2
                let threshold = (frac * 4294967296.0).floor() as u64;
                if (r as u64) < threshold {
                    pick_hi(hi_bits)
                } else {
                    lo_bits
                }
            }
        };
        sign | bits
    }

    /// The reference result of an arithmetic operation: NaN operands first (the first one, quieted), then the f64
    /// result rounded once to nearest even; an f64 NaN from non-NaN operands is the default NaN.
    pub fn binary(&self, a: u32, b: u32, op: fn(f64, f64) -> f64) -> u32 {
        let s = self.spec;
        if s.is_nan(a) {
            return s.quiet(a);
        }
        if s.is_nan(b) {
            return s.quiet(b);
        }
        let r = op(s.decode(a), s.decode(b));
        if r.is_nan() {
            return s.default_nan();
        }
        self.round(r, Rounding::NearestEven)
    }

    pub fn sqrt(&self, a: u32) -> u32 {
        let s = self.spec;
        if s.is_nan(a) {
            return s.quiet(a);
        }
        let r = s.decode(a).sqrt();
        if r.is_nan() {
            return s.default_nan();
        }
        self.round(r, Rounding::NearestEven)
    }

    /// minimumNumber (`max` false) / maximumNumber (`max` true), by the IEEE 754-2019 text.
    pub fn min_max(&self, a: u32, b: u32, max: bool) -> u32 {
        let s = self.spec;
        match (s.is_nan(a), s.is_nan(b)) {
            (true, true) => return s.quiet(a),
            (true, false) => return b,
            (false, true) => return a,
            _ => {}
        }
        let (x, y) = (s.decode(a), s.decode(b));
        if x == y {
            // Equal values with different bits are the two zeros: -0 is the smaller.
            let a_negative = a & s.sign_bit() != 0;
            return if a_negative != max { a } else { b };
        }
        if (x < y) != max {
            a
        } else {
            b
        }
    }
}

/// Every NaN pattern of a format converted to f32 by the stated rule: quiet, sign kept, payload aligned at the top.
pub fn nan_to_f32_bits(s: Spec, bits: u32) -> u32 {
    let sign = if bits & s.sign_bit() != 0 {
        0x8000_0000
    } else {
        0
    };
    let payload = bits & (s.quiet_bit() - 1);
    sign | 0x7FC0_0000 | (payload << (23 - s.man_bits))
}

pub fn nan_to_f64_bits(s: Spec, bits: u32) -> u64 {
    let sign = if bits & s.sign_bit() != 0 {
        1u64 << 63
    } else {
        0
    };
    let payload = (bits & (s.quiet_bit() - 1)) as u64;
    sign | 0x7FF8_0000_0000_0000 | (payload << (52 - s.man_bits))
}

/// SplitMix64: a seeded generator for the random pairs (written here, so the gate has no dependencies).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }
}

/// The edge corpus of a 16-bit format: every exponent field near the bottom, the middle and the top, crossed with
/// mantissas at both ends, the middle and in between, in both signs. Covers signed zeros, the subnormal range and
/// its boundary, values near one, the largest finite values, infinities and NaNs (quiet and signaling, with
/// payloads).
pub fn edge_corpus(s: Spec) -> Vec<u32> {
    let fm = (1u32 << s.exp_bits) - 1;
    let mid = (1u32 << (s.exp_bits - 1)) - 1;
    let fields = [
        0,
        1,
        2,
        3,
        mid - 2,
        mid - 1,
        mid,
        mid + 1,
        mid + 2,
        fm - 3,
        fm - 2,
        fm - 1,
        fm,
    ];
    let mm = (1u32 << s.man_bits) - 1;
    let mants = [
        0,
        1,
        2,
        3,
        mm / 3,
        mm / 2,
        mm / 2 + 1,
        mm / 2 + 2,
        2 * (mm / 3),
        mm - 2,
        mm - 1,
        mm,
    ];
    let mut out = Vec::new();
    for sign in [0, s.sign_bit()] {
        for f in fields {
            for m in mants {
                out.push(sign | (f << s.man_bits) | m);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub const MODES: [Rounding; 5] = [
    Rounding::NearestEven,
    Rounding::TowardZero,
    Rounding::Stochastic(0),
    Rounding::Stochastic(0x8000_0000),
    Rounding::Stochastic(u32::MAX),
];
