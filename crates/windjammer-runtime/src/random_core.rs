//! `std::random` functions with one body for both engines: the interpreter compiles this file too (`#[path]` in
//! src/interpreter/mod.rs). Each engine passes its own generator: the runtime `rand::thread_rng()`, the interpreter the
//! one its scheduler seeds in a deterministic run.

use rand::seq::SliceRandom;
use rand::Rng;

const ALPHANUMERIC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// `length` characters out of `A-Z`, `a-z` and `0-9`
pub fn alphanumeric(length: usize, mut rng: impl Rng) -> String {
    (0..length).map(|_| ALPHANUMERIC[rng.gen_range(0..ALPHANUMERIC.len())] as char).collect()
}

/// `length` printable ASCII characters, the space included
pub fn ascii(length: usize, mut rng: impl Rng) -> String {
    (0..length).map(|_| rng.gen_range(0x20u8..0x7f) as char).collect()
}

/// `length` random bytes
pub fn bytes(length: usize, mut rng: impl Rng) -> Vec<u8> {
    (0..length).map(|_| rng.gen()).collect()
}

/// `true` with the given probability; one outside `0.0..=1.0` counts as the nearer end, and NaN counts as `0.0` (never
/// `true`), so no input panics
pub fn bool_with_probability(probability: f64, mut rng: impl Rng) -> bool {
    if probability.is_nan() {
        return false;
    }
    rng.gen_bool(probability.clamp(0.0, 1.0))
}

/// `count` elements in random order, all of them when there are fewer
pub fn sample<T>(mut list: Vec<T>, count: i64, mut rng: impl Rng) -> Vec<T> {
    list.shuffle(&mut rng);
    list.truncate(count.max(0) as usize);
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    #[test]
    fn a_probability_outside_the_range_or_nan_does_not_panic() {
        let rng = || rand::rngs::StdRng::seed_from_u64(7);
        assert!(!bool_with_probability(f64::NAN, rng()));
        assert!(!bool_with_probability(-1.0, rng()));
        assert!(bool_with_probability(2.0, rng()));
        assert!(!bool_with_probability(f64::NEG_INFINITY, rng()));
        assert!(bool_with_probability(f64::INFINITY, rng()));
    }
}
