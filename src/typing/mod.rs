//! The type owner (option C, docs/design/numeric-width-redesign.md section 7). Stage C1: the typed surface of
//! the Rust core types, read by the numeric solver for std method arguments and results.

mod core_signatures;
pub mod core_surface;
pub mod declarations;
pub mod expr_types;
mod names;
mod operand_types;
mod pattern_types;
mod scope;
pub mod signature;
mod test_api;
pub mod type_parameters;
pub mod typed_body;

pub mod std_types;
pub mod value_type;
