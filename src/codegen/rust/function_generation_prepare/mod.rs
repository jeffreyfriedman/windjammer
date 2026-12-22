//! Setup and per-function analyzer state loaded before emitting a regular function.
//!
//! One module per concern; every module adds methods to `CodeGenerator`.

mod borrow_promotion_passes;
mod borrowing_callee_args;
mod call_argument_forwarding;
mod call_site_signature_queries;
mod discard_and_owned_payload;
mod environment;
mod explicit_clone_forwarding;
mod field_and_receiver_mutation;
mod method_registry_registration;
mod owned_mut_facade;
mod owned_sibling_and_delegation;
mod owning_method_use;
mod param_projection_usage;
mod param_read_and_branch_use;
mod receiver_method_args;
mod registry_refresh_from_formals;
mod runtime_forwarding;
mod text_formal_callees;
