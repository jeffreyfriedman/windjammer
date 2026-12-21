//! Method names that exist on some standard, runtime or common external type: the surface table the checker (WJ0015),
//! the interpreter's method registry and the docs all agree on. Generated from stdlib_meta/, Rust std and the method names
//! used across the repository corpora, plus every method declared in `std/**/*.wj` and every method the interpreter
//! implements. The agreement gates live with their consumers: `check::semantic::std_methods` (embedded std) and
//! `tests/interpreter_method_parity_test.rs` (the interpreter registry).

/// One file per name in `registry/std_methods/` (adding a name adds a file and edits no list; registry/README.md),
/// assembled by `build.rs` in byte order, so the table is sorted for `binary_search`.
pub const KNOWN_METHODS: &[&str] = include!(concat!(env!("OUT_DIR"), "/std_methods.rs"));

/// Is `name` a method of the built-in surface (the table above, or an ADR-0018 enumerable method)?
pub fn is_surface_method(name: &str) -> bool {
    KNOWN_METHODS.binary_search(&name).is_ok() || super::enumerable::is_surface_name(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn list_is_sorted_for_binary_search() {
        assert!(super::KNOWN_METHODS.windows(2).all(|w| w[0] < w[1]), "KNOWN_METHODS must be sorted and unique");
    }
}
