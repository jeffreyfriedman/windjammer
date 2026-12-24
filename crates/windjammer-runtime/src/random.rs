//! Random number generation
//!
//! Windjammer's `std::random` module maps to these functions.

use rand::Rng as _;
use rand::SeedableRng;
use std::sync::{Arc, Mutex, PoisonError};

/// Generate random integer in range [min, max)
pub fn int_range(min: i64, max: i64) -> i64 {
    rand::thread_rng().gen_range(min..max)
}

/// Generate random integer in range [min, max]
pub fn range_inclusive(min: i64, max: i64) -> i64 {
    rand::thread_rng().gen_range(min..=max)
}

/// Generate random float in range [0.0, 1.0)
pub fn float() -> f64 {
    rand::thread_rng().gen()
}

/// Generate random float in range [min, max)
pub fn float_range(min: f64, max: f64) -> f64 {
    rand::thread_rng().gen_range(min..max)
}

/// Generate random boolean
pub fn bool() -> bool {
    rand::thread_rng().gen()
}

/// Generate `true` with a given probability
pub fn bool_with_probability(probability: f64) -> bool {
    crate::random_core::bool_with_probability(probability, rand::thread_rng())
}

/// Generate a string of ASCII letters and digits
pub fn alphanumeric(length: usize) -> String {
    crate::random_core::alphanumeric(length, rand::thread_rng())
}

/// Generate a string of printable ASCII characters
pub fn ascii(length: usize) -> String {
    crate::random_core::ascii(length, rand::thread_rng())
}

/// Generate random bytes
pub fn bytes(length: usize) -> Vec<u8> {
    crate::random_core::bytes(length, rand::thread_rng())
}

/// Choose `count` random elements from a vector
pub fn sample<T>(list: Vec<T>, count: i64) -> Vec<T> {
    crate::random_core::sample(list, count, rand::thread_rng())
}

/// Choose random element from slice
pub fn choice<T: Clone>(items: &[T]) -> Option<T> {
    use rand::seq::SliceRandom;
    items.choose(&mut rand::thread_rng()).cloned()
}

/// Shuffle a vector (Windjammer `std::random::shuffle(list: Vec<T>) -> Vec<T>`: the declaration is the contract, the
/// shuffled list is returned)
pub fn shuffle<T>(mut items: Vec<T>) -> Vec<T> {
    use rand::seq::SliceRandom;
    items.shuffle(&mut rand::thread_rng());
    items
}

/// A generator that gives the same values for the same seed. A clone is the same generator, as one handle is in a
/// Windjammer program: a value drawn through either moves both on.
#[derive(Clone, Debug)]
pub struct Rng(Arc<Mutex<rand::rngs::StdRng>>);

/// Create a generator from a seed
pub fn seeded(seed: u64) -> Rng {
    Rng(Arc::new(Mutex::new(rand::rngs::StdRng::seed_from_u64(seed))))
}

impl Rng {
    fn draw<T>(&self, f: impl FnOnce(&mut rand::rngs::StdRng) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Generate random integer in range [min, max)
    pub fn range(&self, min: i64, max: i64) -> i64 {
        self.draw(|r| r.gen_range(min..max))
    }

    /// Generate random float in range [0.0, 1.0)
    pub fn float(&self) -> f64 {
        self.draw(|r| r.gen())
    }

    /// Generate random boolean
    pub fn bool(&self) -> bool {
        self.draw(|r| r.gen())
    }

    /// Shuffle a vector
    pub fn shuffle<T>(&self, mut list: Vec<T>) -> Vec<T> {
        use rand::seq::SliceRandom;
        self.draw(|r| list.shuffle(r));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_int_range() {
        for _ in 0..100 {
            let n = int_range(0, 10);
            assert!((0..10).contains(&n));
        }
    }

    #[test]
    fn test_float() {
        for _ in 0..100 {
            let f = float();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn test_bool() {
        let mut true_count = 0;
        for _ in 0..100 {
            if bool() {
                true_count += 1;
            }
        }
        // Should be roughly 50/50
        assert!(true_count > 20 && true_count < 80);
    }

    #[test]
    fn test_choice() {
        let items = vec![1, 2, 3, 4, 5];
        for _ in 0..10 {
            let chosen = choice(&items);
            assert!(chosen.is_some());
            assert!(items.contains(&chosen.unwrap()));
        }
    }
}
