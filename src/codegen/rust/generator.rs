#![allow(clippy::collapsible_if)]
#![allow(clippy::collapsible_match)]

// Rust code generator
use crate::analyzer::*;
pub use crate::codegen::rust::ir_cutover_config::IrCutoverConfig;
pub use crate::codegen::rust::method_signature::MethodSignature;
use crate::parser::*;
use crate::CompilationTarget;
use std::cell::Cell;

mod borrowed_to_owned;
mod caller_formals;
mod configuration;
mod copy_bindings;
mod forwarder_coercion;
mod global_signature_lookup;
mod if_condition_coercion;
mod method_signature_lookup;
mod param_ownership;
mod path_qualification;
mod reference_bindings;
mod reuse_clones;

/// Convert an IR `OwnedType` to the legacy `OwnershipMode` used by codegen.
pub(crate) fn owned_type_to_ownership_mode(
    owned: &crate::ir::safety_type::OwnedType,
) -> OwnershipMode {
    match owned {
        crate::ir::safety_type::OwnedType::Owned => OwnershipMode::Owned,
        crate::ir::safety_type::OwnedType::Ref(_) => OwnershipMode::Borrowed,
        crate::ir::safety_type::OwnedType::MutRef(_) => OwnershipMode::MutBorrowed,
        crate::ir::safety_type::OwnedType::Copy => OwnershipMode::Owned,
        crate::ir::safety_type::OwnedType::Inferred => OwnershipMode::Owned,
    }
}

pub struct CodeGenerator<'ast> {
    pub(crate) indent_level: usize,
    pub(crate) signature_registry: SignatureRegistry,
    pub(crate) in_wasm_bindgen_impl: bool,
    pub(crate) in_trait_impl: bool, // true if currently generating code for a trait implementation
    /// When in a trait impl, the trait name (for looking up analyzed_trait_methods)
    pub(crate) current_trait_impl_name: Option<String>,
    pub(crate) needs_wasm_imports: bool,
    pub(crate) needs_web_imports: bool,
    pub(crate) needs_js_imports: bool,
    pub(crate) needs_serde_imports: bool,   // For JSON support
    pub(crate) serde_available: bool, // Project-level: serde dependency exists (auto-derive Serialize)
    pub(crate) needs_write_import: bool, // For string capacity optimization (write! macro)
    pub(crate) needs_smallvec_import: bool, // For Phase 8 SmallVec optimization
    pub(crate) needs_cow_import: bool, // For Phase 9 Cow optimization
    pub(crate) needs_hashmap_import: bool, // Auto-detect HashMap usage
    pub(crate) needs_hashset_import: bool, // Auto-detect HashSet usage
    /// A `const` or `static` initializer is being printed: rustc evaluates it.
    pub(crate) in_const_initializer: bool,
    pub(crate) uses_enumerable: bool, // ADR-0018: a surface call needs the inlined `mod wj_enumerable`
    pub(crate) target: CompilationTarget,
    pub(crate) is_module: bool, // true if generating code for a reusable module (not main file)
    pub(crate) current_output_file: std::path::PathBuf, // Path to the Rust file being generated
    pub(crate) current_wj_file: std::path::PathBuf, // Path to the Windjammer file being compiled
    pub(crate) inferred_bounds: std::collections::HashMap<String, crate::inference::InferredBounds>,
    pub(crate) needs_trait_imports: std::collections::HashSet<String>, // Tracks which traits need imports
    pub(crate) bound_aliases: std::collections::HashMap<String, Vec<String>>, // bound Name = Trait + Trait
    // PHASE 3 OPTIMIZATION: Track struct mapping optimizations
    pub(crate) struct_mapping_hints:
        std::collections::HashMap<String, crate::analyzer::MappingStrategy>, // Struct name -> strategy
    // PHASE 4 OPTIMIZATION: Track string operation optimizations
    pub(crate) string_capacity_hints: std::collections::HashMap<usize, usize>, // Statement idx -> capacity
    // PHASE 5 OPTIMIZATION: Track assignment operations that can use compound operators
    pub(crate) assignment_optimizations:
        std::collections::HashMap<String, crate::analyzer::CompoundOp>, // Variable -> compound op
    // PHASE 6 OPTIMIZATION: Track defer drop optimizations
    pub(crate) defer_drop_optimizations: Vec<crate::analyzer::DeferDropOptimization>,
    // PHASE 8 OPTIMIZATION: Track SmallVec optimizations
    pub(crate) smallvec_optimizations:
        std::collections::HashMap<String, crate::analyzer::SmallVecOptimization>, // Variable -> SmallVec config
    // PHASE 9 OPTIMIZATION: Track Cow optimizations
    pub(crate) cow_optimizations: std::collections::HashSet<String>, // Variables that can use Cow
    // AUTO-CLONE: Track where to automatically insert clones
    pub(crate) auto_clone_analysis: Option<crate::auto_clone::AutoCloneAnalysis>,
    // Global monotonic counter mirroring auto_clone::build_usage_map's counter (needs_clone() lookups into clone_sites).
    pub(crate) current_statement_idx: usize,
    pub(crate) auto_clone_counter: usize,
    // `auto_clone_counter` at the end of the last block expression (a match-as-value arm block resumes there).
    pub(crate) block_expr_end_counter: usize,
    // Local index within the current block (0-based; variable_is_only_field_accessed and other block-relative analyses).
    pub(crate) current_block_local_idx: usize,
    // OPTION TAKE/REPLACE: Block-local indices of statements to skip because they were folded into a preceding `.take()` or `.replace()`.
    pub(crate) skip_block_indices: std::collections::HashSet<usize>,
    // IMPLICIT SELF SUPPORT: Track struct fields for implicit self references
    pub(crate) current_struct_fields: std::collections::HashSet<String>, // Field names in current impl block
    pub(crate) current_struct_name: Option<String>, // Name of struct in current impl block
    pub(crate) current_impl_methods: std::collections::HashSet<String>, // Method names in current impl block
    /// Impl types whose sibling methods were preregistered across all impl blocks.
    pub(crate) preregistered_impl_sibling_types: std::collections::HashSet<String>,
    /// WJ source non-`self` formal types per method, merged across impl blocks for one struct.
    pub(crate) struct_method_ast_formal_param_types:
        std::collections::HashMap<String, std::collections::HashMap<String, Vec<Type>>>,
    /// WJ source formal types per free function (authoritative before registry convergence).
    pub(crate) free_function_ast_formal_param_types: std::collections::HashMap<String, Vec<Type>>,
    /// Parallel to `free_function_ast_formal_param_types`: true when the WJ body assigns
    /// through that param's fields/indexes (take/restore → emit `&mut`, not owned).
    pub(crate) free_function_ast_param_field_written: std::collections::HashMap<String, Vec<bool>>,
    /// Structs with ≥1 method that field-reads an owned non-Copy custom formal (lookup facade).
    pub(crate) struct_has_owned_key_field_lookup: std::collections::HashSet<String>,
    /// Structs with ≥1 method that only forwards an owned custom formal to a self sibling.
    pub(crate) struct_has_owned_key_sibling_wrapper: std::collections::HashSet<String>,
    /// Parallel to method AST formals: field-write flags per non-self param.
    pub(crate) struct_method_ast_param_field_written:
        std::collections::HashMap<String, std::collections::HashMap<String, Vec<bool>>>,
    pub(crate) current_impl_instance_methods: std::collections::HashSet<String>, // Methods that take self
    /// Same-impl methods that codegen will emit with owned/`mut self` (consuming receiver).
    pub(crate) current_impl_consuming_self_methods: std::collections::HashSet<String>,
    /// `TypeName::method` keys for zero-arg methods that only return `self.method` Copy field.
    pub(crate) trivial_copy_field_accessors: std::collections::HashSet<String>,
    /// Generic type parameter names from the current impl block (for per-method where clauses).
    pub(crate) current_impl_generic_type_params: Vec<String>,
    /// The bounds the current `impl` block declares itself (`impl<T: Eq> ..`, its `where` clause), `(param, traits)`.
    pub(crate) current_impl_declared_bounds: Vec<(String, Vec<String>)>,
    pub(crate) in_impl_block: bool, // true if currently generating code for an impl block
    // USIZE DETECTION: Track which struct fields have type usize (for auto-casting)
    pub(crate) usize_struct_fields:
        std::collections::HashMap<String, std::collections::HashSet<String>>, // Struct name -> usize field names
    // METHOD RETURN TYPES: method name -> return type (usize auto-casts; infer_expression_type for MethodCall).
    pub(crate) method_return_types: std::collections::HashMap<String, Type>,
    // FUNCTION CONTEXT: Track current function parameters for compound assignment optimization
    pub(crate) current_function_params: Vec<crate::parser::Parameter<'ast>>,
    pub(crate) current_field_moved_params: std::collections::HashSet<String>,
    pub(crate) current_function_name: Option<String>,
    pub(crate) current_function_is_async: bool, // `async fn`: Rust `.await`; elsewhere `t.await` is `t.wait()` (ADR-0004)
    pub(crate) current_function_type_bounds: Vec<(String, Vec<String>)>,
    pub(crate) current_function_return_type: Option<Type>,
    // WINDJAMMER TRAIT INFERENCE: Analyzed trait methods with inferred signatures from ALL impls
    pub(crate) analyzed_trait_methods: std::collections::HashMap<
        String,
        std::collections::HashMap<String, crate::analyzer::AnalyzedFunction<'ast>>,
    >,
    // FUNCTION CONTEXT: Track current function body for data flow analysis
    pub(crate) current_function_body: Vec<&'ast Statement<'ast>>, // Body of the current function being generated
    /// Outer function body at prepare time: nested blocks replace `current_function_body`; pure-forwarding refresh skips those.
    pub(crate) full_function_body_snapshot: Vec<&'ast Statement<'ast>>,
    // BRANCH TYPE CONSISTENCY: no auto string conversion when any branch uses .as_str() (Cell: set from immutable call sites)
    pub(crate) suppress_string_conversion: Cell<bool>,
    pub(crate) printed_literal_widths: super::solver_widths::PrintedWidths, // the literal printer's own width decisions
    /// When true, string literals emit `"...".to_string()` (owned String contexts: match arms, returns, if values, etc.)
    pub(crate) coerce_string_literals_to_owned: bool,
    // LOCAL VARIABLE TRACKING: Stack of scopes, each scope contains local variable names Enables proper variable shadowing of field names
    pub(crate) local_variable_scopes: Vec<std::collections::HashSet<String>>,
    // EXPRESSION CONTEXT: Track if we're generating code whose value will be used
    // Prevents adding semicolons to final expressions in if-else/match when used as values
    pub(crate) in_expression_context: bool,
    // Suppress Vec::<T>::new() turbofish when let binding already has type ascription
    pub(crate) suppress_collection_turbofish: bool,
    // TDD: Track if we're generating the top-level function body (enables return optimization)
    pub(crate) in_function_body: bool,
    // TDD: Track if the current statement being generated is the last in its block
    pub(crate) current_is_last_statement: bool,
    // TRAIT TRACKING: Track which custom types support PartialEq
    pub(crate) partial_eq_types: std::collections::HashSet<String>,
    /// Struct (and struct-only) names that transitively contain a trait object (`dyn` / `trait X` field).
    /// Used by `type_contains_trait_object` for `Type::Custom` so outer structs skip `Debug`/`Clone`.
    pub(crate) trait_object_types: std::collections::HashSet<String>,
    // MATCH ARM CONTEXT: Force string conversion in match arm blocks
    pub(crate) in_match_arm_needing_string: bool,
    // MATCH STATEMENT CONTEXT: Track if we're in a match used as a statement (not expression)
    // In statement-context matches, arm blocks should have semicolons on all statements
    pub(crate) in_statement_match: bool,
    // FOR-LOOP AUTO-BORROW: Track local variables that need `&` in for-loops because they are used after the loop (pre-computed per function body)
    pub(crate) for_loop_borrow_needed: std::collections::HashSet<String>,
    /// `for x in owner.field` when `owner` is used in later statements in the same block (P3.321).
    pub(crate) for_loop_field_owner_borrow_needed: std::collections::HashSet<String>,
    // BORROWED ITERATOR VARIABLES: Track variables that are iterating over borrowed collections
    // These variables are references, so accessing their fields requires .clone()
    pub(crate) borrowed_iterator_vars: std::collections::HashSet<String>,
    // Track variables bound in for-loops with &mut iteration (need * for compound assignments)
    pub(crate) mut_borrowed_iterator_vars: std::collections::HashSet<String>,
    // When true, emit `get_mut` instead of `get` for the next HashMap method call.
    // Set by statement_generation when a let-binding from .get() has a mutated downstream value.
    pub(crate) upgrade_get_to_get_mut: bool,
    // OWNED STRING ITERATOR VARIABLES: Track variables from for-loops over Vec<String> These need to be borrowed when used in String += operations
    pub(crate) owned_string_iterator_vars: std::collections::HashSet<String>,
    // MATCH ARM BINDINGS: Track variables bound in match arm patterns (EnumVariant bindings)
    // These are OWNED values extracted from enums, NOT references (even with .clone())
    // TDD FIX for E0614: prevent adding * to Copy type match bindings in comparisons
    pub(crate) match_arm_bindings: std::collections::HashSet<String>,
    // USIZE VARIABLES: Track variables assigned from .len() for auto-casting
    pub(crate) usize_variables: std::collections::HashSet<String>,
    /// Locals emitted as `i32` (`let mut i: i32 = …`) — slice index needs `as usize` (P3.335).
    pub(crate) codegen_i32_binding_names: std::collections::HashSet<String>,
    pub(crate) literal_init_wj_int_loop_counters: std::collections::HashSet<String>,
    pub(crate) explicit_wj_int_annotated_locals: std::collections::HashSet<String>,
    /// Module-level `const NAME: string = "…"` identifiers (lower to `&'static str` in Rust).
    pub(crate) module_string_consts: std::collections::HashSet<String>,
    /// Constants whose value is computed at run time (`"${N} items"`, a call), by name and `module::NAME`: built once.
    pub(crate) computed_consts: std::collections::HashSet<String>,
    /// `computed_consts` covers every file of the library, this one included.
    pub(crate) library_consts_known: bool,
    /// Module-level `const` / `static` name → type (for identifier inference in expressions).
    pub(crate) module_const_types: std::collections::HashMap<String, Type>,
    // Nesting depth of loop bodies — explicit `.clone()` in loops must be preserved.
    pub(crate) loop_body_depth: u32,
    // UNUSED LET BINDINGS: Track let bindings whose variable is never used after declaration.
    // Keyed by (line, column) of the let statement's source location.
    // These will be prefixed with `_` in the generated Rust to suppress "unused variable" warnings.
    pub(crate) unused_let_bindings: std::collections::HashSet<(usize, usize)>,
    // INFERRED BORROWED PARAMS: Parameters inferred to be borrowed (for field access cloning)
    pub(crate) inferred_borrowed_params: std::collections::HashSet<String>,
    // INFERRED MUT BORROWED PARAMS: Parameters inferred to be &mut (for avoiding double &mut in passthrough)
    pub(crate) inferred_mut_borrowed_params: std::collections::HashSet<String>,
    // PHASE 2 STRING OPTIMIZATION: Track string parameters optimized to &str These need .to_string() when passed to methods expecting owned String
    pub(crate) str_ref_optimized_params: std::collections::HashSet<String>,
    /// Owned `String` formals that only flow into map/set key lookups (`get(&key)` at call sites).
    pub(crate) collection_key_owned_params: std::collections::HashSet<String>,
    /// Formals whose emitted Rust signature is already `&T` / `&mut T` (synced during param emission).
    pub(crate) emitted_rust_ref_formals: std::collections::HashSet<String>,
    /// Per-function call-site arg indices that need `&mut` (from emitted `&mut T` formals).
    pub(crate) function_emitted_mut_arg_indices:
        std::collections::HashMap<String, std::collections::HashSet<usize>>,
    /// Emitted non-self formal strings from preregister (callee borrow passthrough).
    pub(crate) preregistered_free_function_emitted_params:
        std::collections::HashMap<String, Vec<String>>,
    /// Arg indices recorded while emitting the current function's `&mut T` formals.
    pub(crate) current_fn_emitted_mut_arg_indices: std::collections::HashSet<usize>,
    /// Params that keep owned Rust formals but borrow at select call sites (dogfood `put_value`).
    pub(crate) current_fn_mixed_forwarder_params: std::collections::HashSet<String>,
    /// Params that borrow at self/sibling calls inside if conditions (forward-ref guard).
    pub(crate) current_fn_forward_ref_if_params: std::collections::HashSet<String>,
    /// Memo + reentrancy guard for borrow-delegation formal decisions.
    /// Breaks cycles with `param_keeps_owned_engine_key_facade` and avoids stack blowups when
    /// formal emission re-queries borrow delegation many times per param (dogfood BT executor).
    pub(crate) borrow_delegation_formal_cache:
        std::cell::RefCell<std::collections::HashMap<(String, String), bool>>,
    pub(crate) borrow_delegation_formal_in_progress:
        std::cell::RefCell<std::collections::HashSet<(String, String)>>,
    /// Pub builder formals emitted as `impl Into<String>` (windjammer-ui Rust interop).
    pub(crate) into_string_formal_params: std::collections::HashSet<String>,
    /// True when the current function body is a single `self[.field].method(...)` forward.
    pub(crate) current_func_is_pure_forwarding_delegate: bool,
    // USER-WRITTEN CLOSURE: When true, suppress auto-borrowing transformations (preserve user intent)
    pub(crate) in_user_written_closure: bool,
    // USER CLOSURE PARAMS: Track parameters of current user-written closure
    pub(crate) user_closure_params: std::collections::HashSet<String>,
    /// Outer captures passed to Owned formals inside `Fn`/`FnMut`/`fn(...)` must `.clone()`
    /// (P3.580). Cleared for `FnOnce` (spawn) where a single move is valid.
    pub(crate) closure_multi_invoke_captures: bool,
    /// Iterator predicate methods (`filter`, `find`, …): typed closure params become `&T` in Rust.
    pub(crate) closure_predicate_typed_params: bool,
    // ASSIGNMENT TARGET: Flag to suppress auto-clone when generating assignment targets
    pub(crate) generating_assignment_target: bool,
    /// While generating an assignment RHS, use this LHS type for float literal suffixes when
    /// numeric inference returns Unknown (multipass ExprId mismatch, etc.).
    pub(crate) assignment_float_target_type: Option<Type>,
    /// Parallel to `assignment_float_target_type` for int/usize literal suffixes
    /// (`let mut i: usize = 0` → `0_usize`, not `0_i64` under an `int` return).
    pub(crate) assignment_int_target_type: Option<Type>,
    /// Expected type of the call argument currently being generated (method/fn param type
    /// after signature specialization). Drives nested tuple slot ownership
    /// (`Vec<(string,string)>::push((k, ""))` → own empty string).
    pub(crate) call_arg_expected_type: Option<Type>,
    /// When a let-binding has an explicit type annotation, this provides the target type
    /// for `.collect()` turbofish generation (e.g., `let x: Vec<char> = ...collect()`).
    pub(crate) collect_target_type: Option<Type>,
    // VOID BLOCK: When true, last expression in a block gets a semicolon (if-without-else bodies)
    pub(crate) in_void_block: bool,
    // EXPLICIT CLONE SUPPRESSION: When the source has `.clone()` (MethodCall with method "clone"),
    // suppress auto-clone on the object expression to prevent double .clone().clone()
    pub(crate) in_explicit_clone_call: bool,
    // FIELD CHAIN OPTIMIZATION: When accessing a Copy sub-field (e.g., .y on Vec2), suppress borrowed-iterator cloning on the intermediate object.
    // e.g., enemy.velocity.y → no need to clone velocity just to read .y
    pub(crate) suppress_borrowed_clone: bool,
    // TDD FIX: When true, suppress .clone() for borrowed iterator field access in call arguments
    // The Call handler will add .clone() or & based on parameter ownership signature
    pub(crate) in_call_argument_generation: bool,
    // VEC INDEX CONTEXT: When generating the object of a FieldAccess, suppress Vec index
    // auto-clone since Rust allows field access on &T returned by Vec indexing.
    // e.g., players[i].score → no clone needed, just accesses the field through the ref.
    pub(crate) in_field_access_object: bool,
    /// While generating an array/Vec index expression — Rust infers literal `usize`.
    pub(crate) in_index_context: bool,
    // BORROW CONTEXT: When generating the operand of & or &mut, suppress Vec index
    // auto-clone since we want a reference to the original, not a reference to a clone.
    // e.g., &self.items[i] → reference to element, NOT &self.items[i].clone()
    pub(crate) in_borrow_context: bool,
    /// True while generating an `if`/`while` condition expression (not branch bodies).
    pub(crate) in_if_condition: bool,
    // STRING COMPARISON CONTEXT: Track when generating operands of string comparisons
    // Used to skip explicit * deref of &String (which becomes &str, breaking comparisons) e.g., *id == flag_id → id == flag_id (both &String)
    pub(crate) in_string_comparison: bool,
    // RECURSION GUARD: Track traits currently being generated to prevent infinite recursion
    pub(crate) generating_traits: std::collections::HashSet<String>,
    // RECURSION DEPTH: Track recursion depth to prevent stack overflow
    recursion_depth: usize,
    // LOCAL VARIABLE TYPE TRACKING: Map variable names to their inferred types
    // Populated from struct literals (let x = Foo { .. }), type annotations (let x: Foo = ..),
    // and match-bound patterns (Some(x) from Option<Foo> → x: Foo).
    // Enables qualified method signature lookup for local variables (e.g., x.method() → Foo::method)
    pub(crate) local_var_types: std::collections::HashMap<String, Type>,
    /// Let-bound closures with annotated parameters: the formals a call `f("x")` converts its arguments to.
    pub(crate) local_closure_sigs: crate::codegen::rust::closure_signatures::ClosureSignatures,
    /// Locals bound with explicit `let ri = &i` / `&mut i` (not for-loop `&map`
    /// pattern bindings). Used so `identifier_already_ref` can deref true ref
    /// lets into owned Copy/usize without `*pos` on iterator Copy keys.
    pub(crate) explicit_ref_let_bindings: std::collections::HashSet<String>,
    // STRUCT FIELD TYPE TRACKING: Map struct names to their field types
    // Enables type inference for field accesses (e.g., self.transforms → ComponentArray<T>)
    pub(crate) struct_field_types:
        std::collections::HashMap<String, std::collections::HashMap<String, Type>>,
    /// WJ `struct` names declared in this compilation unit. Shadows stdlib types
    /// of the same name (`use std::url` + local `struct Url`) so literals stay local.
    pub(crate) user_declared_struct_names: std::collections::HashSet<String>,
    /// User structs declared with type parameters (`struct Stack<T>`): a literal alone does not fix their type.
    pub(crate) generic_user_struct_names: std::collections::HashSet<String>,
    // TUPLE STRUCT NAMES (struct Point(i32, i32)): ownership conversion in constructor calls needs owned args
    pub(crate) tuple_struct_names: std::collections::HashSet<String>,
    // USER-DEFINED COPY TYPES (@derive(Copy)): lets is_copy_type recognize them, preventing unnecessary .clone()
    pub(crate) copy_types_registry: std::collections::HashSet<String>,
    /// Types explicitly annotated with `@derive(Copy)` by the user.
    /// Distinguished from auto-derived Copy types to preserve `&mut` semantics
    /// for auto-derived types while allowing value semantics for explicit ones.
    pub(crate) explicit_copy_types_registry: std::collections::HashSet<String>,
    /// Enums known to be non-Copy from library scan (e.g. `Value` with `String` variants).
    pub(crate) non_copy_types_registry: std::collections::HashSet<String>,
    // Types that implement Drop - cannot derive Copy (Rust E0184)
    pub(crate) types_with_drop: std::collections::HashSet<String>,
    pub(crate) idiom: super::program_facts::IdiomScratch, // std-idiom / closure / derive facts
    // STRUCT LITERAL CONTEXT: When generating values for struct literal fields,
    // array literals should use fixed-size [...] syntax instead of vec![...], since struct fields have explicit type annotations (e.g., [f32; 3]).
    pub(crate) in_struct_literal_field: bool,
    /// ADR-0014: the array literal being generated is a growable list (`let x = [..]`).
    pub(crate) array_literal_as_list: bool,
    pub(crate) in_owned_value_context: bool,
    pub(crate) in_unsafe_block: bool,
    // STRUCT LITERAL CONTEXT: Track which struct we're currently constructing
    // Enables context-sensitive float type inference (f32 vs f64) for struct fields
    pub(crate) current_struct_literal_name: Option<String>,
    // STRUCT LITERAL CONTEXT: Track which field we're currently generating
    // Enables lookup of field type from struct_field_types for literal inference
    pub(crate) current_struct_field_name: Option<String>,
    // METHOD PARAM OWNERSHIP: Track analyzed ownership of each method's parameters.
    // Populated during function generation; used at call sites to auto-borrow arguments.
    // Key: method_name, Value: vec of (param_name, OwnershipMode).
    pub(crate) method_param_ownership:
        std::collections::HashMap<String, Vec<(String, OwnershipMode)>>,
    // METHOD SIGNATURES BY TYPE: Enhanced type-based method resolution
    // Maps ReceiverType → MethodName → Full Signature (params, return type, ownership)
    // Enables proper type-based decisions without hard-coded method name heuristics
    // Example: "Inventory" → "has_item" → MethodSignature { params: [("item_id", &str), ("qty", i32)], ... }
    pub(crate) method_signatures_by_type:
        std::collections::HashMap<String, std::collections::HashMap<String, MethodSignature>>,
    // STDLIB METHOD SIGNATURES: Preloaded signatures for Vec, String, HashMap, etc.
    // Enables correct parameter type checking for stdlib methods without hard-coding method names
    pub(crate) stdlib_method_signatures:
        std::collections::HashMap<String, std::collections::HashMap<String, MethodSignature>>,
    // ENUM VARIANT TYPE TRACKING: Map "EnumName::VariantName" to field types Enables string literal to String coercion in enum variant constructors
    pub(crate) enum_variant_types: crate::codegen::rust::enum_variant_table::EnumVariantTable,
    /// Stdlib type name → fully-qualified Rust path (`HttpMethod` → `windjammer_runtime::http::HttpMethod`).
    /// Used when string→unit-enum coercion must emit without a sibling `use`.
    pub(crate) stdlib_type_rust_paths: std::collections::HashMap<String, String>,
    /// Struct-like enum variants: same key as `enum_variant_types`, preserves field names for
    /// `infer_match_bound_types` when matching on `&vec[i]` (Rust binds `&T` per field).
    pub(crate) enum_variant_struct_fields: std::collections::HashMap<String, Vec<(String, Type)>>,
    pub(crate) numeric_inference:
        Option<std::sync::Arc<crate::ir::numeric_bridge::UnifiedNumericInference>>,
    /// Full-crate converged registry for multipass library codegen (avoids cloning into every file).
    pub(crate) global_signature_registry: Option<std::sync::Arc<SignatureRegistry>>,
    /// Library `.wj` root (multipass) for resolving submodule paths in auto-imports.
    pub(crate) library_source_root: Option<std::path::PathBuf>,
    /// Root directory of the generated module tree (the build's output directory), named by the driver.
    pub(crate) output_root: Option<std::path::PathBuf>,
    /// Root of the source module tree the generated tree mirrors, named by the driver.
    pub(crate) module_source_root: Option<std::path::PathBuf>,
    /// Maps locally defined type names to Rust module paths (multiple entries when names collide).
    pub(crate) type_defining_modules: std::collections::HashMap<String, Vec<Vec<String>>>,
    /// `(parent_module, symbol)` → child module segment defining that symbol (multipass FFI layout).
    pub(crate) extern_submodule_qualifiers: std::collections::HashMap<(String, String), String>,
    /// Import alias names (`use std::collections::HashMap as Map` → "Map"): stdlib type mappings never override them.
    pub(crate) import_aliases: std::collections::HashSet<String>,
    /// Module alias → last segment of the original path (`use crate::ffi::gpu_safe as gpu` → { "gpu": "gpu_safe" }),
    /// to resolve qualified calls through aliases for signature lookup.
    pub(crate) module_alias_map: std::collections::HashMap<String, String>,
    /// Function import alias → fully qualified path (`use dep::fn as alias`).
    pub(crate) import_fn_alias_map: std::collections::HashMap<String, String>,
    /// Names `use` brings in as constants (`use std::f32::consts::PI`): a receiver of this name is a value, not a type.
    pub(crate) imported_const_names: std::collections::HashSet<String>,
    pub(crate) imported_fn_names: std::collections::HashMap<String, String>, // `use crate::ops::double`: bare name -> the path it names
    /// Names imported via `use std::strings` (etc.) that map to windjammer_runtime modules.
    /// Used to emit `module::fn` instead of `module.fn` for free functions.
    pub(crate) runtime_std_module_imports: std::collections::HashSet<String>,
    /// First segment of non-`std`/`crate`/`super`/`self` `use` paths (`tokio`, `axum`, `serde`).
    /// MethodCall on these identifiers uses `::`, not a hardcoded crate-name list.
    pub(crate) imported_path_roots: std::collections::HashSet<String>,
    /// Simple names of all extern (FFI) functions across all modules.
    /// Used by codegen to wrap calls in `unsafe {}` even when signature lookup fails.
    pub(crate) extern_function_names: std::collections::HashSet<String>,
    /// Module aliases that resolve to `ffi` paths (e.g., `use engine::ffi::input` → "input").
    /// Calls through these modules are assumed to be extern C and wrapped in `unsafe {}`.
    pub(crate) ffi_module_aliases: std::collections::HashSet<String>,
    /// Names of inline modules declared in the current program (Item::Mod).
    /// Used by generate_use to add `self::` prefix for `pub use` re-exports
    /// of items from inline sibling modules (Rust requires `self::` for these).
    pub(crate) inline_module_names: std::collections::HashSet<String>,
    /// Inline modules containing the function being generated (its `AnalyzedFunction::module_path`, C3).
    pub(crate) current_module_path: Vec<String>,
    /// Callee expression address -> resolver definition path (`same_crate_callee.rs`, C3).
    pub(crate) call_targets: std::collections::HashMap<usize, String>,
    /// Methods whose self receiver was upgraded from Borrowed to MutBorrowed
    /// during codegen (body-modification analysis). Used to update registry
    /// before writing metadata so cross-file builds see correct ownership.
    /// Key: qualified method name (e.g., "UnifiedRenderer::render_mesh").
    pub(crate) self_receiver_upgrades: std::collections::HashMap<String, OwnershipMode>,
    /// IR cutover configuration: which categories read from IR SafetyType instead of AnalyzedFunction.
    /// When all flags are true, the IR pipeline is the sole source of truth.
    pub(crate) ir_cutover: IrCutoverConfig,
    /// Explicit compiler configuration (production defaults unless the driver injects one).
    pub(crate) config: crate::compiler_config::CompilerConfig,
    /// Per-function IR data, populated when the IR pipeline runs alongside legacy codegen.
    /// When set and a cutover flag is enabled, the corresponding codegen reads from here.
    pub(crate) current_ir_function: Option<crate::ir::IrFunction>,
    /// C6 clone facts for the function being emitted (`move_at_last_use.rs`).
    pub(crate) clone_facts: super::move_at_last_use::CloneFacts,
    /// Full IR module (all functions), set when cutover is active. Functions are looked up
    /// by name when codegen begins processing each AnalyzedFunction.
    pub(crate) ir_module_functions: Vec<crate::ir::IrFunction>,
    /// Full IR module retained for solver binding lookup at call sites (`resolve_call_arg_actual_type`).
    pub(crate) ir_module: Option<crate::ir::pipeline::IrModule>,
    /// Hard errors for boundary calls with no registry signature (fail closed — no guesses).
    pub(crate) boundary_signature_errors: std::cell::RefCell<Vec<String>>,
}

// RECURSION GUARD MACRO: Check depth before entering recursive functions
const MAX_RECURSION_DEPTH: usize = 500; // Conservative limit to prevent stack overflow

impl<'ast> CodeGenerator<'ast> {
    /// Increment recursion depth and check if we've exceeded the limit
    pub(super) fn enter_recursion(&mut self, context: &str) -> Result<(), String> {
        self.recursion_depth += 1;
        if self.recursion_depth > MAX_RECURSION_DEPTH {
            crate::neprintln!(
                "🚨 RECURSION DEPTH EXCEEDED in {}: {} levels",
                context,
                self.recursion_depth
            );
            return Err(format!(
                "Maximum recursion depth ({}) exceeded in {}. Possible infinite recursion.",
                MAX_RECURSION_DEPTH, context
            ));
        }
        // CI FIX: Use % instead of is_multiple_of() for Rust <1.83 compatibility
        // is_multiple_of() was added in Rust 1.83 (Dec 26, 2024), but CI runs on stable (1.82)
        #[allow(clippy::manual_is_multiple_of)]
        if self.recursion_depth % 100 == 0 {
            crate::neprintln!(
                "⚠️  High recursion depth in {}: {} levels",
                context,
                self.recursion_depth
            );
        }
        Ok(())
    }

    /// Decrement recursion depth when exiting a recursive function
    pub(super) fn exit_recursion(&mut self) {
        if self.recursion_depth > 0 {
            self.recursion_depth -= 1;
        }
    }

    /// Identifier should use `::` for associated/static calls (`tokio::spawn`, `Vec::new`).
    /// Import- and declaration-driven — not a crate/method name list.
    pub fn new(registry: SignatureRegistry, target: CompilationTarget) -> Self {
        let extern_fn_names = registry.collect_all_extern_names();
        CodeGenerator {
            indent_level: 0,
            signature_registry: registry,
            in_wasm_bindgen_impl: false,
            in_trait_impl: false,
            current_trait_impl_name: None, // Set when generating trait impl methods
            needs_wasm_imports: false,
            needs_web_imports: false,
            needs_js_imports: false,
            needs_serde_imports: false,
            serde_available: false,
            needs_write_import: false,
            needs_smallvec_import: false,
            needs_cow_import: false,
            needs_hashmap_import: false,
            needs_hashset_import: false,
            in_const_initializer: false,
            uses_enumerable: false,
            target,
            is_module: false,
            current_output_file: std::path::PathBuf::new(),
            current_wj_file: std::path::PathBuf::new(),
            inferred_bounds: std::collections::HashMap::new(),
            needs_trait_imports: std::collections::HashSet::new(),
            bound_aliases: std::collections::HashMap::new(),
            struct_mapping_hints: std::collections::HashMap::new(),
            string_capacity_hints: std::collections::HashMap::new(),
            assignment_optimizations: std::collections::HashMap::new(),
            defer_drop_optimizations: Vec::new(),
            smallvec_optimizations: std::collections::HashMap::new(),
            cow_optimizations: std::collections::HashSet::new(),
            auto_clone_analysis: None,
            current_statement_idx: 0,
            auto_clone_counter: 0,
            block_expr_end_counter: 0,
            current_block_local_idx: 0,
            skip_block_indices: std::collections::HashSet::new(),
            current_struct_fields: std::collections::HashSet::new(),
            current_struct_name: None,
            current_impl_methods: std::collections::HashSet::new(),
            preregistered_impl_sibling_types: std::collections::HashSet::new(),
            struct_method_ast_formal_param_types: std::collections::HashMap::new(),
            free_function_ast_formal_param_types: std::collections::HashMap::new(),
            free_function_ast_param_field_written: std::collections::HashMap::new(),
            struct_has_owned_key_field_lookup: std::collections::HashSet::new(),
            struct_has_owned_key_sibling_wrapper: std::collections::HashSet::new(),
            struct_method_ast_param_field_written: std::collections::HashMap::new(),
            current_impl_instance_methods: std::collections::HashSet::new(),
            current_impl_consuming_self_methods: std::collections::HashSet::new(),
            trivial_copy_field_accessors: std::collections::HashSet::new(),
            current_impl_generic_type_params: Vec::new(),
            current_impl_declared_bounds: Vec::new(),
            in_impl_block: false,
            usize_struct_fields: std::collections::HashMap::new(),
            method_return_types: std::collections::HashMap::new(),
            current_function_params: Vec::new(),
            current_field_moved_params: std::collections::HashSet::new(),
            current_function_name: None,
            current_function_is_async: false,
            current_function_type_bounds: Vec::new(),
            current_function_return_type: None,
            current_function_body: Vec::new(),
            full_function_body_snapshot: Vec::new(),
            suppress_string_conversion: Cell::new(false),
            printed_literal_widths: Default::default(),
            coerce_string_literals_to_owned: false,
            for_loop_borrow_needed: std::collections::HashSet::new(),
            for_loop_field_owner_borrow_needed: std::collections::HashSet::new(),
            borrowed_iterator_vars: std::collections::HashSet::new(),
            mut_borrowed_iterator_vars: std::collections::HashSet::new(),
            upgrade_get_to_get_mut: false,
            match_arm_bindings: std::collections::HashSet::new(),
            owned_string_iterator_vars: std::collections::HashSet::new(),
            usize_variables: std::collections::HashSet::new(),
            codegen_i32_binding_names: std::collections::HashSet::new(),
            literal_init_wj_int_loop_counters: std::collections::HashSet::new(),
            explicit_wj_int_annotated_locals: std::collections::HashSet::new(),
            module_string_consts: std::collections::HashSet::new(),
            computed_consts: std::collections::HashSet::new(),
            library_consts_known: false,
            module_const_types: std::collections::HashMap::new(),
            loop_body_depth: 0,
            unused_let_bindings: std::collections::HashSet::new(),
            inferred_borrowed_params: std::collections::HashSet::new(),
            inferred_mut_borrowed_params: std::collections::HashSet::new(),
            str_ref_optimized_params: std::collections::HashSet::new(),
            collection_key_owned_params: std::collections::HashSet::new(),
            emitted_rust_ref_formals: std::collections::HashSet::new(),
            function_emitted_mut_arg_indices: std::collections::HashMap::new(),
            preregistered_free_function_emitted_params: std::collections::HashMap::new(),
            current_fn_emitted_mut_arg_indices: std::collections::HashSet::new(),
            current_fn_mixed_forwarder_params: std::collections::HashSet::new(),
            current_fn_forward_ref_if_params: std::collections::HashSet::new(),
            borrow_delegation_formal_cache: std::cell::RefCell::new(
                std::collections::HashMap::new(),
            ),
            borrow_delegation_formal_in_progress: std::cell::RefCell::new(
                std::collections::HashSet::new(),
            ),
            into_string_formal_params: std::collections::HashSet::new(),
            current_func_is_pure_forwarding_delegate: false,
            in_user_written_closure: false,
            user_closure_params: std::collections::HashSet::new(),
            closure_multi_invoke_captures: false,
            closure_predicate_typed_params: false,
            generating_assignment_target: false,
            assignment_float_target_type: None,
            assignment_int_target_type: None,
            call_arg_expected_type: None,
            collect_target_type: None,
            in_void_block: false,
            in_explicit_clone_call: false,
            suppress_borrowed_clone: false,
            in_field_access_object: false,
            in_index_context: false,
            in_call_argument_generation: false,
            in_borrow_context: false,
            in_if_condition: false,
            in_string_comparison: false,
            partial_eq_types: std::collections::HashSet::new(),
            trait_object_types: std::collections::HashSet::new(),
            in_match_arm_needing_string: false,
            in_statement_match: false,
            local_variable_scopes: Vec::new(),
            in_expression_context: false,
            suppress_collection_turbofish: false,
            in_function_body: false,
            current_is_last_statement: false,
            analyzed_trait_methods: std::collections::HashMap::new(),
            generating_traits: std::collections::HashSet::new(),
            recursion_depth: 0,
            local_var_types: std::collections::HashMap::new(),
            local_closure_sigs: Default::default(),
            explicit_ref_let_bindings: std::collections::HashSet::new(),
            struct_field_types: std::collections::HashMap::new(),
            user_declared_struct_names: std::collections::HashSet::new(),
            generic_user_struct_names: std::collections::HashSet::new(),
            tuple_struct_names: std::collections::HashSet::new(),
            copy_types_registry: std::collections::HashSet::new(),
            explicit_copy_types_registry: std::collections::HashSet::new(),
            non_copy_types_registry: std::collections::HashSet::new(),
            types_with_drop: std::collections::HashSet::new(),
            idiom: Default::default(),
            in_struct_literal_field: false,
            array_literal_as_list: false,
            in_owned_value_context: false,
            in_unsafe_block: false,
            current_struct_literal_name: None,
            current_struct_field_name: None,
            numeric_inference: None,
            method_param_ownership: std::collections::HashMap::new(),
            method_signatures_by_type: std::collections::HashMap::new(),
            stdlib_method_signatures:
                crate::codegen::rust::stdlib_method_signatures::init_stdlib_method_signatures(),
            enum_variant_types: Default::default(),
            stdlib_type_rust_paths: std::collections::HashMap::new(),
            enum_variant_struct_fields: std::collections::HashMap::new(),
            library_source_root: None,
            output_root: None,
            module_source_root: None,
            global_signature_registry: None,
            type_defining_modules: std::collections::HashMap::new(),
            extern_submodule_qualifiers: std::collections::HashMap::new(),
            import_aliases: std::collections::HashSet::new(),
            module_alias_map: std::collections::HashMap::new(),
            import_fn_alias_map: std::collections::HashMap::new(),
            imported_const_names: Default::default(),
            imported_fn_names: Default::default(),
            runtime_std_module_imports: std::collections::HashSet::new(),
            imported_path_roots: std::collections::HashSet::new(),
            extern_function_names: extern_fn_names,
            ffi_module_aliases: std::collections::HashSet::new(),
            inline_module_names: std::collections::HashSet::new(),
            current_module_path: Vec::new(),
            call_targets: std::collections::HashMap::new(),
            self_receiver_upgrades: std::collections::HashMap::new(),
            ir_cutover: IrCutoverConfig::production(),
            config: crate::compiler_config::CompilerConfig::default(),
            current_ir_function: None,
            clone_facts: Default::default(),
            ir_module_functions: Vec::new(),
            ir_module: None,
            boundary_signature_errors: std::cell::RefCell::new(Vec::new()),
        }
    }

    pub fn new_for_module(registry: SignatureRegistry, target: CompilationTarget) -> Self {
        let mut gen = Self::new(registry, target);
        gen.is_module = true;
        gen
    }

    /// Apply codegen self-receiver upgrades to a registry snapshot.
    /// When codegen determines a method needs `&mut self` (via body-modification
    /// analysis) but the analyzer only inferred `Borrowed`, update the registry
    /// so metadata reflects the actual generated code for cross-file builds.
    pub fn apply_self_receiver_upgrades(&self, registry: &mut SignatureRegistry) {
        for (qualified_name, upgrade_mode) in &self.self_receiver_upgrades {
            if let Some(sig) = registry.signatures.get_mut(qualified_name) {
                sig.upgrade_self_receiver(*upgrade_mode);
            }
        }
    }

    pub(crate) fn indent(&self) -> String {
        "    ".repeat(self.indent_level)
    }

    /// Map Windjammer decorators to Rust attributes
    /// This abstraction layer allows us to use semantic Windjammer names
    /// while generating appropriate Rust attributes based on compilation target
    pub(crate) fn map_decorator(&mut self, name: &str) -> String {
        match (name, self.target) {
            ("export", CompilationTarget::Wasm) => {
                self.needs_wasm_imports = true;
                "wasm_bindgen".to_string()
            }
            ("export", CompilationTarget::Node) => {
                // Future: Node.js native modules via Neon
                "neon::export".to_string()
            }
            ("export", CompilationTarget::Python) => {
                // Future: Python bindings via PyO3
                "pyfunction".to_string()
            }
            ("export", CompilationTarget::C) => {
                // Future: C FFI
                "no_mangle".to_string()
            }
            ("test", _) => "test".to_string(),
            ("async", _) => "async".to_string(),
            ("ignore", _) => "ignore".to_string(),
            ("timeout", _) => "test".to_string(), // timeout needs body wrapping (not done)
            ("bench", _) => "bench".to_string(),  // benchmark tests would use criterion
            // HTTP method decorators for Axum
            ("get", _) => "axum::routing::get".to_string(),
            ("post", _) => "axum::routing::post".to_string(),
            ("put", _) => "axum::routing::put".to_string(),
            ("delete", _) => "axum::routing::delete".to_string(),
            ("patch", _) => "axum::routing::patch".to_string(),
            // Pass through other decorators as-is
            (other, _) => other.to_string(),
        }
    }

    /// Enter argument-generation scope. Saves context flags that must be
    /// restored after `generate_expression` returns so that nested calls
    /// don't leak context into the outer expression.
    ///
    /// Drop the returned guard to restore the previous flag values.
    pub(crate) fn arg_gen_scope(&mut self) -> ArgGenScope {
        let saved = ArgGenScope {
            in_field_access_object: self.in_field_access_object,
            in_call_argument_generation: self.in_call_argument_generation,
            coerce_string_literals_to_owned: self.coerce_string_literals_to_owned,
            in_match_arm_needing_string: self.in_match_arm_needing_string,
        };
        self.in_field_access_object = false;
        self.in_call_argument_generation = true;
        self.coerce_string_literals_to_owned = false;
        self.in_match_arm_needing_string = false;
        saved
    }

    /// Restore context flags saved by `arg_gen_scope`.
    pub(crate) fn restore_arg_gen_scope(&mut self, scope: ArgGenScope) {
        self.in_field_access_object = scope.in_field_access_object;
        self.in_call_argument_generation = scope.in_call_argument_generation;
        self.coerce_string_literals_to_owned = scope.coerce_string_literals_to_owned;
        self.in_match_arm_needing_string = scope.in_match_arm_needing_string;
    }
}

/// Saved state of argument-generation context flags.
/// Created by `CodeGenerator::arg_gen_scope()` and consumed by `restore_arg_gen_scope()`.
pub(crate) struct ArgGenScope {
    in_field_access_object: bool,
    in_call_argument_generation: bool,
    coerce_string_literals_to_owned: bool,
    in_match_arm_needing_string: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::safety_type::{OwnedType, Region};

    #[test]
    fn test_owned_type_to_ownership_mode_mapping() {
        assert_eq!(
            owned_type_to_ownership_mode(&OwnedType::Owned),
            OwnershipMode::Owned
        );
        assert_eq!(
            owned_type_to_ownership_mode(&OwnedType::Ref(Region::fresh(0))),
            OwnershipMode::Borrowed
        );
        assert_eq!(
            owned_type_to_ownership_mode(&OwnedType::MutRef(Region::fresh(1))),
            OwnershipMode::MutBorrowed
        );
        assert_eq!(
            owned_type_to_ownership_mode(&OwnedType::Copy),
            OwnershipMode::Owned
        );
        assert_eq!(
            owned_type_to_ownership_mode(&OwnedType::Inferred),
            OwnershipMode::Owned
        );
    }

    #[test]
    fn static_call_root_is_import_driven_not_crate_name_list() {
        let mut gen = CodeGenerator::new(SignatureRegistry::empty(), CompilationTarget::Rust);
        assert!(gen.identifier_is_static_call_root("Vec"));
        assert!(gen.identifier_is_static_call_root("std"));
        assert!(
            !gen.identifier_is_static_call_root("tokio"),
            "unimported crate names must not be a hardcoded module list"
        );
        gen.imported_path_roots.insert("tokio".into());
        assert!(gen.identifier_is_static_call_root("tokio"));
        assert!(
            !gen.identifier_is_static_call_root("log"),
            "short names used as locals must stay instance receivers until imported"
        );
        gen.runtime_std_module_imports.insert("log".into());
        assert!(gen.identifier_is_static_call_root("log"));
    }

    #[test]
    fn static_call_root_imported_module_shadowed_by_local_binding() {
        let mut gen = CodeGenerator::new(SignatureRegistry::empty(), CompilationTarget::Rust);
        gen.imported_path_roots.insert("tree".into());
        assert!(gen.identifier_is_static_call_root("tree"));
        gen.match_arm_bindings.insert("tree".into());
        assert!(
            !gen.identifier_is_static_call_root("tree"),
            "if let Some(tree) must use . not :: even when tree is an imported module path"
        );
    }
}
