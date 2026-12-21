//! Integer methods rustc's std defines on only some integer types. A call on any other receiver is `E0599` in a compiled
//! build (WJ0015), so `wj check` reports it too, and the interpreter, which refuses what `wj check` rejects, agrees.

/// Why `ty.method()` does not exist, or `None` when it does (or `ty` is not a primitive integer type).
pub fn missing_on_int(ty: &str, method: &str) -> Option<&'static str> {
    let signed = matches!(ty, "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "int");
    let unsigned = matches!(ty, "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "uint");
    match method {
        "checked_abs" | "checked_isqrt" if unsigned => {
            Some("only signed integers have it (an unsigned value is never negative)")
        }
        "checked_next_power_of_two" if signed => Some("only unsigned integers have it"),
        // `checked_next_multiple_of` on a signed integer is unstable in Rust (`int_roundings`): neither engine accepts it
        "checked_next_multiple_of" if signed => {
            Some("it is unstable in Rust for signed integers: only unsigned integers have it")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::missing_on_int;

    #[test]
    fn receivers_rustc_rejects_are_rejected_and_the_rest_are_not() {
        assert!(missing_on_int("u32", "checked_abs").is_some());
        assert!(missing_on_int("u32", "checked_isqrt").is_some());
        assert!(missing_on_int("i32", "checked_next_power_of_two").is_some());
        assert!(missing_on_int("i64", "checked_next_multiple_of").is_some());
        assert!(missing_on_int("i32", "checked_abs").is_none());
        assert!(missing_on_int("u32", "checked_next_multiple_of").is_none());
        assert!(missing_on_int("String", "checked_abs").is_none());
    }
}
