//! Which functions each std module provides (`strings::trim`, `fs::read_to_string`, ...), so `wj check` can reject
//! a call to one that does not exist (`strings.index_of`) instead of leaving it to the interpreter or rustc.
//! A function counts when any engine provides it (see the table's header); the table is regenerated and
//! checked by `tests/std_functions_surface_test.rs`. The same file lists every other item (type, trait, constant,
//! module, re-export) of the modules whose exports can all be read from their sources, so `wj check` can reject
//! `use std::fs::File` when `std::fs` declares no `File`.

#[path = "std_functions_table.rs"]
mod table;

pub use table::{STD_FUNCTIONS, STD_ITEMS};

/// The functions of std module `module`, or `None` when the table does not cover the module (then nothing is
/// known to be missing from it).
pub fn module(module: &str) -> Option<&'static [&'static str]> {
    STD_FUNCTIONS.iter().find(|(m, _)| *m == module).map(|(_, fs)| *fs)
}

/// Every std module either table covers.
pub fn modules() -> impl Iterator<Item = &'static str> {
    STD_FUNCTIONS.iter().map(|(m, _)| *m).chain(STD_ITEMS.iter().map(|(m, _)| *m))
}

/// `Some(false)` only when `module` is covered and has no function `name`.
pub fn exists(module_name: &str, name: &str) -> Option<bool> {
    module(module_name).map(|fs| fs.contains(&name))
}

/// The non-function items of std module `module`, or `None` when the item table does not cover the module (then no
/// import from it is known to be missing).
pub fn items(module: &str) -> Option<&'static [&'static str]> {
    STD_ITEMS.iter().find(|(m, _)| *m == module).map(|(_, is)| *is)
}

/// Whether std module `module_name` declares an item (function, type, trait, constant, module or re-export) `name`:
/// `Some(false)` only when every name the module exports is known (it is in both tables) and `name` is not one of them.
pub fn item_exists(module_name: &str, name: &str) -> Option<bool> {
    let items = items(module_name)?;
    let fns = module(module_name).unwrap_or_default();
    Some(items.contains(&name) || fns.contains(&name))
}

/// The wrapper type a std function returns, for the functions whose result is a `Result` or an `Option`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapper {
    Option,
    Result,
}

/// Declared return wrappers: `std/env/mod.wj` declares `get -> Option<string>`; `var` and `current_dir` return a
/// `Result` (the interpreter builtins in `interpreter/builtins/std_fns.rs` and the runtime agree).
const RETURNS: &[(&str, &str, Wrapper)] =
    &[("env", "current_dir", Wrapper::Result), ("env", "get", Wrapper::Option), ("env", "var", Wrapper::Result)];

/// The wrapper `std::<module>::<name>` returns, if the table knows it.
pub fn returns(module_name: &str, name: &str) -> Option<Wrapper> {
    RETURNS.iter().find(|(m, f, _)| *m == module_name && *f == name).map(|(_, _, w)| *w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_wrappers_name_functions_the_table_has() {
        assert_eq!(returns("env", "var"), Some(Wrapper::Result));
        assert_eq!(returns("env", "get"), Some(Wrapper::Option));
        assert_eq!(returns("env", "args"), None);
        for (m, f, _) in RETURNS {
            assert_eq!(exists(m, f), Some(true), "{m}::{f} is a std function");
        }
    }

    #[test]
    fn item_lookups() {
        assert_eq!(item_exists("fs", "Metadata"), Some(true), "a runtime struct");
        assert_eq!(item_exists("fs", "read_to_string"), Some(true), "a function is an item too");
        assert_eq!(item_exists("fs", "File"), Some(false), "std::fs declares no File");
        assert_eq!(item_exists("not_a_std_module", "X"), None);
        for (m, is) in STD_ITEMS {
            assert!(is.windows(2).all(|w| w[0] < w[1]), "{m}: sorted and unique");
        }
    }

    #[test]
    fn lookups() {
        assert_eq!(exists("strings", "trim"), Some(true));
        assert_eq!(exists("strings", "index_of"), Some(false));
        assert_eq!(exists("not_a_std_module", "x"), None);
        for (m, fs) in STD_FUNCTIONS {
            assert!(!fs.is_empty(), "{m}: an empty module is left out of the table");
            assert!(fs.windows(2).all(|w| w[0] < w[1]), "{m}: sorted and unique");
        }
    }
}
