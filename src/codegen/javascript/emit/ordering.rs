//! `Ordering` for JavaScript: its values are the Numbers -1 / 0 / 1. Its constants and methods, and the comparison family
//! (`cmp`, `sort_by`, ...), are rows of `std/rust_core.wji`; this is what the type itself prints as.

use super::Js;
use crate::codegen::portable::ordering;
use crate::codegen::portable::ty::Ty;

impl<'m> Js<'m> {
    /// The built-in `Ordering` is in use (the program does not declare its own).
    pub fn builtin_ordering(&self, t: &Ty) -> bool {
        ordering::is_ordering(t) && !self.m.enums.iter().any(|e| e.name == ordering::NAME)
    }
}
