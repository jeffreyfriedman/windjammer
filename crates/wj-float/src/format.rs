//! The one rounding core: every format is a `Format`, every bit pattern travels as a `u64`, and every narrowing
//! result goes through `round_pack`. Integer arithmetic only.

use crate::Rounding;
use std::cmp::Ordering;

/// A binary interchange-style format: a sign bit, `exp_bits` of biased exponent, `man_bits` of mantissa.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Format {
    pub exp_bits: u32,
    pub man_bits: u32,
    /// OCP E4M3: no infinities, and the all-ones exponent with an all-ones mantissa is the only NaN.
    pub finite_only: bool,
}

pub(crate) const F64: Format = Format {
    exp_bits: 11,
    man_bits: 52,
    finite_only: false,
};
pub(crate) const F32: Format = Format {
    exp_bits: 8,
    man_bits: 23,
    finite_only: false,
};
pub(crate) const F16: Format = Format {
    exp_bits: 5,
    man_bits: 10,
    finite_only: false,
};
pub(crate) const BF16: Format = Format {
    exp_bits: 8,
    man_bits: 7,
    finite_only: false,
};
pub(crate) const E4M3: Format = Format {
    exp_bits: 4,
    man_bits: 3,
    finite_only: true,
};
pub(crate) const E5M2: Format = Format {
    exp_bits: 5,
    man_bits: 2,
    finite_only: false,
};

/// What a bit pattern means. A finite nonzero value is exactly `sig * 2^exp`, with `sig > 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Zero,
    Finite { sig: u64, exp: i32 },
    Inf,
    Nan,
}

impl Format {
    pub fn bias(self) -> i32 {
        (1 << (self.exp_bits - 1)) - 1
    }
    /// The unbiased exponent of the smallest normal value.
    pub fn emin(self) -> i32 {
        1 - self.bias()
    }
    /// The unbiased exponent of the largest finite value.
    pub fn emax(self) -> i32 {
        let top = (1 << self.exp_bits) - 1;
        if self.finite_only {
            top - self.bias()
        } else {
            top - 1 - self.bias()
        }
    }
    const fn man_mask(self) -> u64 {
        (1 << self.man_bits) - 1
    }
    const fn exp_field_max(self) -> u64 {
        (1 << self.exp_bits) - 1
    }
    pub fn sign_bit(self) -> u64 {
        1 << (self.exp_bits + self.man_bits)
    }
    pub const fn quiet_bit(self) -> u64 {
        1 << (self.man_bits - 1)
    }
    fn max_finite(self) -> u64 {
        if self.finite_only {
            (self.exp_field_max() << self.man_bits) | (self.man_mask() - 1)
        } else {
            ((self.exp_field_max() - 1) << self.man_bits) | self.man_mask()
        }
    }
    /// The magnitude bits of infinity, or of the NaN that stands in for it in a format without infinities.
    fn overflow(self) -> u64 {
        if self.finite_only {
            self.canonical_nan_magnitude()
        } else {
            self.exp_field_max() << self.man_bits
        }
    }
    const fn canonical_nan_magnitude(self) -> u64 {
        (self.exp_field_max() << self.man_bits) | self.man_mask()
    }
    /// The default NaN of an invalid operation: positive, quiet, zero payload.
    pub const fn default_nan(self) -> u64 {
        if self.finite_only {
            self.canonical_nan_magnitude()
        } else {
            (self.exp_field_max() << self.man_bits) | self.quiet_bit()
        }
    }
    fn sign_of(self, negative: bool) -> u64 {
        if negative {
            self.sign_bit()
        } else {
            0
        }
    }

    pub fn is_negative(self, bits: u64) -> bool {
        bits & self.sign_bit() != 0
    }

    pub fn classify(self, bits: u64) -> Class {
        let field = (bits >> self.man_bits) & self.exp_field_max();
        let man = bits & self.man_mask();
        if field == self.exp_field_max() {
            if self.finite_only {
                if man == self.man_mask() {
                    return Class::Nan;
                }
            } else if man == 0 {
                return Class::Inf;
            } else {
                return Class::Nan;
            }
        }
        if field == 0 {
            if man == 0 {
                return Class::Zero;
            }
            return Class::Finite {
                sig: man,
                exp: self.emin() - self.man_bits as i32,
            };
        }
        let sig = man | (1 << self.man_bits);
        Class::Finite {
            sig,
            exp: field as i32 - self.bias() - self.man_bits as i32,
        }
    }

    pub fn is_nan(self, bits: u64) -> bool {
        self.classify(bits) == Class::Nan
    }

    /// A NaN with the quiet bit set (sign and payload kept).
    pub fn quiet(self, bits: u64) -> u64 {
        if self.finite_only {
            bits
        } else {
            bits | self.quiet_bit()
        }
    }

    /// Round the exact value `(-1)^negative * (sig + sticky) * 2^exp` into this format. `sticky` says the exact value
    /// lies strictly between `sig` and `sig + 1` units of `2^exp`; callers that set it keep at least two bits below
    /// the target precision in `sig`, and use it only with `NearestEven`.
    pub fn round_pack(
        self,
        negative: bool,
        sig: u64,
        exp: i32,
        sticky: bool,
        mode: Rounding,
    ) -> u64 {
        let sign = self.sign_of(negative);
        if sig == 0 {
            debug_assert!(!sticky, "a sticky value needs a nonzero significand");
            return sign;
        }
        let man = self.man_bits as i32;
        let msb = 63 - sig.leading_zeros() as i32;
        let e = exp + msb;
        if e > self.emax() + 1 {
            return sign | self.overflowed(mode);
        }
        // The exponent of the last kept bit: one ulp of the result.
        let q = e.max(self.emin()) - man;
        let s = q - exp;
        let (mut kept, round_up) = if s <= 0 {
            (sig << (-s) as u32, false)
        } else {
            let (kept, rem, half) = if s >= 64 {
                (0u64, sig as u128, 1u128 << (s - 1).min(127))
            } else {
                (
                    sig >> s,
                    (sig & ((1u64 << s) - 1)) as u128,
                    1u128 << (s - 1),
                )
            };
            let up = match mode {
                Rounding::NearestEven => rem > half || (rem == half && (sticky || kept & 1 == 1)),
                Rounding::TowardZero => false,
                Rounding::Stochastic(bits) => {
                    debug_assert!(!sticky, "stochastic rounding takes exact values only");
                    let frac32 = if s >= 32 {
                        rem.checked_shr((s - 32) as u32).unwrap_or(0)
                    } else {
                        rem << (32 - s)
                    };
                    (bits as u128) < frac32
                }
            };
            (kept, up)
        };
        if round_up {
            kept += 1;
        }
        let magnitude = (((q + man + self.bias() - 1) as u64) << self.man_bits) + kept;
        if magnitude > self.max_finite() {
            return sign | self.overflowed(mode);
        }
        sign | magnitude
    }

    fn overflowed(self, mode: Rounding) -> u64 {
        match mode {
            Rounding::TowardZero => self.max_finite(),
            Rounding::NearestEven | Rounding::Stochastic(_) => self.overflow(),
        }
    }

    /// Convert `bits` of this format into `to`, rounding with `mode`. Exact whenever `to` holds every value.
    pub fn convert(self, to: Format, bits: u64, mode: Rounding) -> u64 {
        let negative = self.is_negative(bits);
        let sign = to.sign_of(negative);
        match self.classify(bits) {
            Class::Zero => sign,
            Class::Inf => sign | to.overflow(),
            Class::Finite { sig, exp } => to.round_pack(negative, sig, exp, false, mode),
            Class::Nan => {
                if to.finite_only {
                    return sign | to.canonical_nan_magnitude();
                }
                let payload = bits & (self.quiet_bit() - 1);
                let moved = if to.man_bits >= self.man_bits {
                    payload << (to.man_bits - self.man_bits)
                } else {
                    payload >> (self.man_bits - to.man_bits)
                };
                sign | (to.exp_field_max() << to.man_bits) | to.quiet_bit() | moved
            }
        }
    }

    /// IEEE comparison: `None` when either operand is NaN; `-0 == +0`.
    pub fn compare(self, a: u64, b: u64) -> Option<Ordering> {
        if self.is_nan(a) || self.is_nan(b) {
            return None;
        }
        Some(self.ordered_key(a).cmp(&self.ordered_key(b)))
    }

    /// A key whose integer order is the numeric order of non-NaN values, with both zeros equal.
    fn ordered_key(self, bits: u64) -> i64 {
        let magnitude = (bits & (self.sign_bit() - 1)) as i64;
        if self.is_negative(bits) {
            -magnitude
        } else {
            magnitude
        }
    }

    /// The order of `minimumNumber`/`maximumNumber`: numeric, with `-0` below `+0`.
    fn total_key(self, bits: u64) -> i64 {
        let magnitude = (bits & (self.sign_bit() - 1)) as i64;
        if self.is_negative(bits) {
            -magnitude - 1
        } else {
            magnitude
        }
    }

    /// IEEE 754-2019 minimumNumber (`want_max` false) or maximumNumber (`want_max` true).
    pub fn min_max(self, a: u64, b: u64, want_max: bool) -> u64 {
        match (self.is_nan(a), self.is_nan(b)) {
            (true, true) => self.quiet(a),
            (true, false) => b,
            (false, true) => a,
            (false, false) => {
                let a_first = if want_max {
                    self.total_key(a) >= self.total_key(b)
                } else {
                    self.total_key(a) <= self.total_key(b)
                };
                if a_first {
                    a
                } else {
                    b
                }
            }
        }
    }

    /// The NaN that a binary operation returns when an operand is NaN: the first one, quieted.
    pub fn nan_operand(self, a: u64, b: u64) -> Option<u64> {
        if self.is_nan(a) {
            return Some(self.quiet(a));
        }
        if self.is_nan(b) {
            return Some(self.quiet(b));
        }
        None
    }
}
