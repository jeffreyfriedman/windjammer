//! The checked `clamp` of `std::math`, one body for both engines: the interpreter compiles this file too (`#[path]` in
//! src/interpreter/mod.rs). The panic message lives here, so the two engines cannot word it differently. The runtime
//! panics with the `Err` text and the interpreter raises it as the program's panic.

/// `value` moved into `min..=max`, or the panic message when the limits are crossed or either is NaN
pub fn clamp_f64(value: f64, min: f64, max: f64) -> Result<f64, String> {
    if min.partial_cmp(&max).is_none_or(|o| o.is_gt()) {
        return Err(format!("min > max, or either was NaN. min = {min:?}, max = {max:?}"));
    }
    Ok(value.clamp(min, max))
}

/// `value` moved into `min..=max`; crossed or NaN limits are the program's panic, with the message of [`clamp_f64`]
pub fn clamp_f64_or_panic(value: f64, min: f64, max: f64) -> f64 {
    clamp_f64(value, min, max).unwrap_or_else(|message| panic!("{message}"))
}

/// `value` moved into `min..=max`, or the panic message when the limits are crossed
pub fn clamp_i64(value: i64, min: i64, max: i64) -> Result<i64, String> {
    if min > max {
        return Err(format!("min > max. min = {min}, max = {max}"));
    }
    Ok(value.clamp(min, max))
}

/// `value` moved into `min..=max`; crossed limits are the program's panic, with the message of [`clamp_i64`]
pub fn clamp_i64_or_panic(value: i64, min: i64, max: i64) -> i64 {
    clamp_i64(value, min, max).unwrap_or_else(|message| panic!("{message}"))
}
