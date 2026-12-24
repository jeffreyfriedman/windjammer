//! Rust code generation modules
//!
//! This module contains the Rust code generator split into logical components:
//! - **generator**: Main CodeGenerator coordinator
//! - **expressions**: Expression generation
//! - **statements**: Statement generation  
//! - **items**: Top-level item generation (functions, structs, enums, etc.)
//! - **types**: Type conversion (Windjammer → Rust)
//! - **literals**: Literal expression generation (pure functions)
//! - **optimizations**: Optimization passes
//! - **helpers**: Utility functions
//! - **backend**: Backend trait implementation

pub mod aosoa_transform;
pub mod enum_variant_table;
pub mod extension_trait_lowering;
pub mod trait_owned_string_write_back;
pub mod arm_string_analysis;
mod borrowed_element_realization;
pub mod assignment_statement_generation;
pub mod ast_utilities;
pub mod async_generation;
pub mod solver_widths;
pub mod assignment_target_type;
pub mod auto_super_type_imports;
pub mod backend;
pub mod binary_expression_generation;
pub mod block_generation;
mod param_shadow_scope;
mod let_scope_lookup;
pub mod call_expression_generation;
pub mod call_signature_resolution;
pub mod call_site_borrow;
pub mod source_map_align;
pub mod closure_escape;
mod function_formal_parameter_post;
mod int_formal_scan_extra;
mod let_statement_context;
mod declared_type_scope;
mod program_facts;
mod self_field_get_call;
mod same_crate_callee;
mod callee_identity;
mod binding_identity;
mod type_balancing_fixups;
pub mod closure_generation;
pub mod codegen_helpers;
pub mod collection_detection;
pub mod const_static_generation;
pub mod constant_folding;
pub mod copy_semantics;
pub mod data_structure_generation;
pub mod defer_drop_generation;
pub mod defer_lowering;
pub mod durable_lowering;
pub mod display_from_to_string;
pub mod expression_generation;
pub mod expression_helpers;
mod expression_type_inference;
pub mod expression_utilities;
mod enumerable_lowering;
pub mod float_type_utilities;
pub mod for_statement_generation;
mod function_extern_generation;
mod function_formal_parameter_generation;
pub mod function_generation;
mod function_generation_body;
mod function_generation_prepare;
mod call_arg_owned_outer_formal;
pub(crate) mod closure_signatures;
mod function_generation_forwarder_params;
mod function_generation_signature;
mod function_implicit_self_generation;
mod function_parameterized_tests_generation;
mod function_self_helpers;
mod function_wrapping_generation;
pub mod generator;
pub mod generator_type_formatting;
pub mod helpers;
pub mod identifier_and_literal_generation;
pub mod if_statement_generation;
pub mod import_generation;
mod inline_module_items;
mod int_promotion_type_inference;
mod ir_call_site;
mod ir_cutover_config;
mod ir_cutover_test_api;
mod slice_arg_to_vec;
pub mod item_generation;
pub mod let_statement_generation;
pub mod literals;
pub mod loop_statement_generation;
pub mod intrinsic_lowering;
pub mod macro_and_string_generation;
pub mod macro_conversion;
mod lazy_adapter_collect;
mod unused_runtime_imports;
mod match_arm_tuple_slots;
mod match_binding_type_inference;
pub mod match_statement_generation;
mod element_borrow_conflict;
mod text_alias_let;
mod text_comparison_operands;
mod move_at_last_use;
mod mut_scalar_args;
pub mod method_signature;
pub mod operator_generation;
pub mod operators;
pub mod pattern_analysis;
pub mod pattern_generation;
pub mod program_generation;
pub mod recursive_struct_layout;
pub mod return_statement_generation;
pub mod rust_coercion_rules;
pub mod self_analysis;
pub mod signature_promotion;
pub mod formal_slot;
pub mod simd_transform;
pub mod list_literal_context;
pub mod optional_chain_lowering;
pub mod match_scrutinee_borrow;
pub mod owned_string_tail_coercion;
pub mod method_receiver_resolution;
pub mod statement_generation;
pub mod stored_callables;
pub mod struct_field_coercion;
pub mod untyped_let_value;
pub mod statement_mut_binding_scan;
pub mod stdlib_method_signatures;
pub mod stdlib_signature_specialization;
pub mod string_analysis;
pub mod string_utilities;
pub mod trait_derivation;
pub mod type_analysis;
pub mod type_analysis_pure;
pub mod type_balancing;
pub mod type_casting;
pub mod type_classification_utilities;
mod type_name_inference;
pub mod typed_lowering;
pub mod types;
mod usize_expression_type_inference;
pub mod variable_analysis;

// Re-export the main CodeGenerator for backward compatibility
pub use generator::CodeGenerator;
pub use generator::IrCutoverConfig;

// Re-export the backend
pub use backend::RustBackend;

// Re-export commonly used functions
pub use types::type_to_rust;
pub mod method_call_analyzer;
pub mod method_call_expression_generation;
pub mod rust_stdlib_annotations;
pub mod runtime_signatures;
pub mod stdlib_method_traits;
