//! `std::cmp::Ordering`, the type of a comparison's result.
//!
//! `Ordering` is the built-in type `Ty::Adt("Ordering")` (unless the program declares its own
//! `Ordering`); its values are `Less`/`Equal`/`Greater`, which emitters represent as -1/0/1. Its
//! constants and methods, and the comparison family (`cmp`, `partial_cmp`, `sort_by`, `max_by`, ...),
//! are rows of `std/rust_core.wji` (`trait Ordering`, `trait Any`, `trait Vec`, `trait Iterator`).

use super::ty::Ty;

/// The name of the type, as `trait Ordering` of `std/rust_core.wji` spells it (`CoreType::Ordering`).
pub const NAME: &str = "Ordering";

pub fn ty() -> Ty {
    Ty::Adt(NAME.into(), vec![])
}

pub fn is_ordering(t: &Ty) -> bool {
    matches!(t, Ty::Adt(n, a) if n == NAME && a.is_empty())
}
