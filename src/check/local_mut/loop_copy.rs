//! WJ0208 (ADR-0049): the loop variable of a by-value `for` loop over a place is changed.
//!
//! `for mut p in v { p.x += 1 }` walks copies of the elements of `v`, so the change would be lost: the loop is
//! refused. "Changed" is ADR-0002's definition, decided by the same walk as WJ0051 (`walk.rs`): an assignment to the
//! variable, to a field or an element of it (plain or compound), a method that changes its receiver, or passing it
//! where the callee changes its argument. Loops over a range or over a value of their own (`v.clone()`, a call) are
//! not affected. Reported by `wj check`, `wj build` and `wj run` alike, before any code is generated or run.

use super::walk::{Found, LoopCopy};
use crate::diagnostics::{Diagnostic, SourceIndex};

/// The registry code.
pub const CODE: &str = "WJ0208";

/// The diagnostic for one changed copy: primary span at the change, secondary span at the loop variable.
pub fn diagnostic(f: &Found, copy: &LoopCopy, ix: &SourceIndex<'_>, loc: &crate::check::locate::Locator<'_>, masked: &[(usize, usize)]) -> Option<Diagnostic> {
    let name = &f.binding.name;
    let place = &copy.place;
    let changed = loc.word(&f.at, name)?.with_label(format!("changes the copy `{name}`, not `{place}`"));
    let mut d = Diagnostic::error(CODE, format!("`{name}` is a copy of an element of `{place}`: changing it does not change `{place}`"))
        .at(changed)
        .with_note("a `for` loop over a variable, field or element walks copies of the elements (ADR-0049); a change to the copy would be lost, so the loop is refused")
        .with_help(format!("to change the elements of `{place}`, write the loop as `for {} in mut {place}`", copy.pattern))
        .with_help(format!("to work on a scratch copy, say so: `for {} in {place}.clone()`", copy.pattern_mut));
    if let Some(end) = f.binding.stmt_end.as_ref().map(|l| ix.offset(l.line, l.column)) {
        if let Some(at) = super::decl::binding_offset(ix.text(), masked, end, "for", name) {
            d = d.with_secondary(ix.span(at, at + name.len()).with_label(format!("a copy of each element of `{place}`")));
        }
    }
    Some(d)
}
