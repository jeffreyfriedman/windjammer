//! Conservative AST-level semantic checks that need no type checker. See `check/MODULE.md`.

mod checker;
mod declared;
mod elements;
mod index;
mod arms;
mod iterators;
mod mismatch;
mod rules;
mod std_methods;
mod visit;

pub use checker::{check_file, FileInput};
pub(crate) use declared::Declared;
pub(crate) use index::FileNames;
pub use index::{is_std_name, Index};
pub(crate) use mismatch::check_literal;
pub(crate) use visit::{walk_block, walk_expr, walk_items, Visitor};
