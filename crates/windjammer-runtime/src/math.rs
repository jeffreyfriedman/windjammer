//! Mathematical functions
//!
//! Windjammer's `std::math` module maps to these functions.

/// Absolute value
pub fn abs_i64(x: i64) -> i64 {
    x.abs()
}

pub fn abs_f64(x: f64) -> f64 {
    x.abs()
}

/// Power
pub fn pow_f64(base: f64, exp: f64) -> f64 {
    base.powf(exp)
}

pub fn pow_i32(base: i32, exp: u32) -> i32 {
    base.pow(exp)
}

/// Square root
pub fn sqrt(x: f64) -> f64 {
    x.sqrt()
}

/// Ceiling
pub fn ceil(x: f64) -> f64 {
    x.ceil()
}

/// Floor
pub fn floor(x: f64) -> f64 {
    x.floor()
}

/// Round
pub fn round(x: f64) -> f64 {
    x.round()
}

/// Minimum
pub fn min_i64(a: i64, b: i64) -> i64 {
    a.min(b)
}

pub fn min_f64(a: f64, b: f64) -> f64 {
    a.min(b)
}

/// Maximum
pub fn max_i64(a: i64, b: i64) -> i64 {
    a.max(b)
}

pub fn max_f64(a: f64, b: f64) -> f64 {
    a.max(b)
}

/// Trigonometric functions
pub fn sin(x: f64) -> f64 {
    x.sin()
}

pub fn cos(x: f64) -> f64 {
    x.cos()
}

pub fn tan(x: f64) -> f64 {
    x.tan()
}

/// Constants
pub const PI: f64 = std::f64::consts::PI;
pub const E: f64 = std::f64::consts::E;

/// The cube root
pub fn cbrt(x: f64) -> f64 {
    x.cbrt()
}

/// The integer part
pub fn trunc(x: f64) -> f64 {
    x.trunc()
}

/// The arcsine, in radians
pub fn asin(x: f64) -> f64 {
    x.asin()
}

/// The arccosine, in radians
pub fn acos(x: f64) -> f64 {
    x.acos()
}

/// The arctangent, in radians
pub fn atan(x: f64) -> f64 {
    x.atan()
}

/// The hyperbolic sine
pub fn sinh(x: f64) -> f64 {
    x.sinh()
}

/// The hyperbolic cosine
pub fn cosh(x: f64) -> f64 {
    x.cosh()
}

/// The hyperbolic tangent
pub fn tanh(x: f64) -> f64 {
    x.tanh()
}

/// `e` to the power `x`
pub fn exp(x: f64) -> f64 {
    x.exp()
}

/// 2 to the power `x`
pub fn exp2(x: f64) -> f64 {
    x.exp2()
}

/// The natural logarithm
pub fn ln(x: f64) -> f64 {
    x.ln()
}

/// The base 2 logarithm
pub fn log2(x: f64) -> f64 {
    x.log2()
}

/// The base 10 logarithm
pub fn log10(x: f64) -> f64 {
    x.log10()
}

/// `1.0` or `-1.0`, the sign of `x`, or NaN
pub fn signum(x: f64) -> f64 {
    x.signum()
}

/// Degrees as radians
pub fn to_radians(x: f64) -> f64 {
    x.to_radians()
}

/// Radians as degrees
pub fn to_degrees(x: f64) -> f64 {
    x.to_degrees()
}

/// Whether `x` is NaN
pub fn is_nan(x: f64) -> bool {
    x.is_nan()
}

/// Whether `x` is an infinity
pub fn is_infinite(x: f64) -> bool {
    x.is_infinite()
}

/// Whether `x` is neither an infinity nor NaN
pub fn is_finite(x: f64) -> bool {
    x.is_finite()
}

/// `base` to the power `exp`
pub fn pow(base: f64, exp: f64) -> f64 {
    base.powf(exp)
}

/// The angle of the point `(x, y)`, in radians
pub fn atan2(y: f64, x: f64) -> f64 {
    y.atan2(x)
}

/// The length of the hypotenuse
pub fn hypot(x: f64, y: f64) -> f64 {
    x.hypot(y)
}

/// The logarithm in the given base
pub fn log(x: f64, base: f64) -> f64 {
    x.ln() / base.ln()
}

/// `x` with the sign of `y`
pub fn copysign(x: f64, y: f64) -> f64 {
    x.copysign(y)
}

/// `x * y + z`, rounded once
pub fn fma(x: f64, y: f64, z: f64) -> f64 {
    x.mul_add(y, z)
}

/// `value`, moved into `min..=max`
pub fn clamp_f64(value: f64, min: f64, max: f64) -> f64 {
    crate::math_core::clamp_f64(value, min, max).unwrap_or_else(|message| panic!("{message}"))
}

/// `value`, moved into `min..=max`
pub fn clamp_i64(value: i64, min: i64, max: i64) -> i64 {
    crate::math_core::clamp_i64(value, min, max).unwrap_or_else(|message| panic!("{message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_abs() {
        assert_eq!(abs_i64(-5), 5);
        assert_eq!(abs_f64(-2.5), 2.5);
    }

    #[test]
    fn test_sqrt() {
        assert_eq!(sqrt(4.0), 2.0);
        assert_eq!(sqrt(9.0), 3.0);
    }

    #[test]
    fn test_round() {
        assert_eq!(round(3.7), 4.0);
        assert_eq!(round(3.2), 3.0);
    }

    #[test]
    fn test_min_max() {
        assert_eq!(min_i64(5, 10), 5);
        assert_eq!(max_i64(5, 10), 10);
    }
}
