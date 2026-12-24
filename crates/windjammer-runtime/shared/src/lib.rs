//! What the compiler (its interpreter and `wj check`) and the runtime library of compiled programs share: one
//! implementation, one dependency of both, so the two engines cannot disagree.
//!
//! * [`caps_core`]     the capability model: vocabulary, path, host and name matching, grants (ADR-0021)
//! * [`durable_core`]  the `durable fn` journal (ADR-0021 E4b; feature `durable`)
//! * [`net_core`]      the sockets of `std::net` (ADR-0032)
//! * [`platform_core`] file operations that differ per OS (docs/design/platform-boundary.md)

pub mod caps_core;
#[cfg(feature = "durable")]
pub mod durable_core;
pub mod net_core;
pub mod platform_core;
