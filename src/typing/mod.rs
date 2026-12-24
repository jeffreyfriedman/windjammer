//! The type owner (option C, docs/design/numeric-width-redesign.md section 7). Stage C1: the typed surface of
//! the Rust core types, read by the numeric solver for std method arguments and results.

pub mod core_surface;
pub mod declarations;
pub mod signature;
mod test_api;
pub mod type_parameters;

pub mod std_types;
pub mod value_type;
