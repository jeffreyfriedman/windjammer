//! The kernel IR: the one device-code IR of every GPU path (see `docs/adr/0051-kernel-ir.md`).
//!
//! A kernel is per-lane SSA with structured `if` and counted `loop`, typed memory in four spaces, barriers, subgroup
//! operations, atomics and fences with ordering and scope, matrix fragments and `mma`, conversions with named
//! roundings and fault-flag writes, under a per-kernel precision profile.
//!
//! - `ir`: the data model.
//! - `types`: the scalar type tags (the full set, narrow floats and block formats as tags only) and the conversion
//!   table.
//! - `validate`: the gate every kernel passes; each failure names one rule.
//! - `print` and `parse`: the canonical text form, for goldens, fixtures and bug reports.
//!
//! This crate is a leaf: it depends on nothing, and nothing here evaluates arithmetic.

pub mod ir;
mod names;
pub mod parse;
pub mod print;
pub mod types;
pub mod validate;

pub use ir::Kernel;
pub use parse::{parse, ParseError};
pub use print::print;
pub use validate::{validate, Invalid, Rule};
