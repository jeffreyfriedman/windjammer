//! IR node definitions.
//!
//! IR nodes wrap AST declarations with safety type information.
//! During Phase 1, `IrFunction` is constructed from `AnalyzedFunction`
//! as a lossless bridge. In later phases, the constraint solver will
//! populate IR nodes directly.

use crate::analyzer::{AnalyzedFunction, OwnershipMode};
use crate::ir::annotations::OptimizationHints;
use crate::ir::safety_type::{BaseType, OwnedType, Region, SafetyType};
use crate::parser::ast::types::Type;
use std::collections::{HashMap, HashSet};

/// Qualified IR function name (`Type::method` for impl methods, bare name otherwise).
/// The analyzer's mode for the receiver of a method that uses `self` without declaring it.
pub fn implicit_self_mode(analyzed: &crate::analyzer::AnalyzedFunction) -> Option<crate::analyzer::OwnershipMode> {
    let declared = analyzed.decl.parameters.iter().any(|p| p.name == "self");
    analyzed.decl.parent_type.as_ref().filter(|_| !declared).and(analyzed.inferred_ownership.get("self").copied())
}

pub fn ir_function_name_from_decl(name: &str, parent_type: Option<&str>) -> String {
    if let Some(parent) = parent_type {
        format!("{parent}::{name}")
    } else {
        name.to_string()
    }
}

/// Ownership mode implied by the declared parameter type in source.
/// The IR solver is authoritative; explicit `&T` / `&mut T` in signatures map to borrows.
pub fn ownership_mode_from_param_type(ty: &Type) -> OwnershipMode {
    match ty {
        Type::Reference(_) => OwnershipMode::Borrowed,
        Type::MutableReference(_) => OwnershipMode::MutBorrowed,
        _ => OwnershipMode::Owned,
    }
}

/// Whether a parameter type should seed `Owned` before body/call-site analysis.
pub fn param_ownership_seed_is_copy(ty: &Type) -> bool {
    match ty {
        Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String => true,
        Type::Custom(name) => matches!(
            name.as_str(),
            "i8" | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "isize"
                | "usize"
                | "()"
        ),
        _ => false,
    }
}

/// Convert an ownership mode to IR `OwnedType`, allocating fresh regions for borrows.
pub fn ownership_mode_to_owned_type(mode: OwnershipMode, region_counter: &mut u32) -> OwnedType {
    match mode {
        OwnershipMode::Owned => OwnedType::Owned,
        OwnershipMode::Borrowed => {
            let r = Region::fresh(*region_counter);
            *region_counter += 1;
            OwnedType::Ref(r)
        }
        OwnershipMode::MutBorrowed => {
            let r = Region::fresh(*region_counter);
            *region_counter += 1;
            OwnedType::MutRef(r)
        }
    }
}

/// An IR-level function — carries safety types for all parameters and locals.
#[derive(Debug, Clone)]
pub struct IrFunction {
    /// Function name (qualified if in an impl block).
    pub name: String,

    /// Safety type of each parameter, keyed by parameter name.
    pub param_types: HashMap<String, SafetyType>,

    /// Safety type of the return value.
    pub return_type: SafetyType,

    /// Which local variables are mutated (derived from analyzer).
    pub mutated_locals: HashSet<String>,

    /// Which parameters are mutated (derived from analyzer).
    pub mutated_params: HashSet<String>,

    /// Parameters eligible for &str optimization.
    pub str_ref_params: HashSet<String>,

    /// Optimization annotations (derived from analyzer phases 2-9).
    pub optimizations: OptimizationHints,

    /// Solver-resolved safety types for local variables.
    pub local_types: HashMap<String, SafetyType>,

    /// Expression-level IR body (populated during lowering).
    pub body: Vec<IrNode>,

    /// Provenance only (convergence plan C2): for each parameter, its ownership after every
    /// pipeline stage that changed it, in order (`analyzer-seed`, `solver`, then each post-pass).
    /// Never read by a decision; `wj explain-ownership` uses it to name the pass that overrode
    /// the solver, which is the deletion list for C5.
    pub ownership_trail: std::collections::BTreeMap<String, Vec<(&'static str, OwnedType)>>,

    /// Semantic fact NUM-LITERAL-WIDTH (C4): integer literals (by their own source position) whose
    /// width the solver fixed from their uses (`i == 0` with `i: i64`, a push into `Vec<i32>`).
    /// Only signed 32/64-bit widths are published; unsigned and index widths stay with the
    /// legacy collector until the solver models `len()`/indexing.
    pub literal_widths: std::collections::BTreeMap<(usize, usize), crate::ir::safety_type::BaseType>,

    /// Semantic fact NUM-LOCAL-I64 (C4): locals bound once whose width the solver fixed to `int` (i64)
    /// from a use (a typed field, parameter or call formal), never from the numeric default.
    pub solver_i64_locals: std::collections::BTreeSet<String>,

    /// Semantic fact NUM-LOCAL-WIDTH (ADR-0028): singly bound locals whose class the solver fixed
    /// (any integer width, `usize` included), never the numeric default.
    pub solver_local_widths: std::collections::BTreeMap<String, crate::ir::safety_type::BaseType>,

    /// Semantic fact NUM-USE-WIDTH: the solved width of each read of a local (by the identifier's source position),
    /// for the binding that read names. A name bound twice with different widths (`let mut i = 0` over a `len()`,
    /// later `let mut i = 0` against a `u32`) has no NUM-LOCAL-WIDTH, but each read still has its binding's width.
    pub use_widths: std::collections::BTreeMap<(usize, usize), crate::ir::safety_type::BaseType>,


    /// Solver types of each read of a local (by the identifier's source position), for the binding the read names.
    /// A name bound twice with different types (`for t in words` then `let t: int`) has no `local_types` entry.
    pub use_local_types: std::collections::BTreeMap<(usize, usize), SafetyType>,

    /// Semantic fact NUM-USIZE (ADR-0028): the width of each `len()`-like index source (by the call's
    /// source position). `usize` needs nothing; another width is converted at the call (NUM-USIZE-TO-INT).
    pub index_source_widths: std::collections::BTreeMap<(usize, usize), crate::ir::safety_type::BaseType>,

    /// Semantic fact NUM-OPERAND-WIDTH (ADR-0028): the integer width of a value that is no local (a constant, a field, an
    /// element, a call's result), by `numeric_facts::conversion_key`.
    pub operand_widths: std::collections::BTreeMap<crate::ir::numeric_facts::ConversionKey, crate::ir::safety_type::BaseType>,

    /// Semantic fact NUM-MIXED-WIDTH (ADR-0028): the declared width of each operand of an operator that meets two of them,
    /// by `numeric_facts::conversion_key`.
    pub mixed_widths: std::collections::BTreeMap<crate::ir::numeric_facts::ConversionKey, crate::ir::safety_type::BaseType>,

    /// Semantic fact NUM-UNSETTLED (ADR-0028): the values whose width no declaration and no use settled, by
    /// `numeric_facts::conversion_key`. A backend may print one at the `int` default; it may not cut a value to fit a guess.
    pub unsettled: std::collections::BTreeSet<crate::ir::numeric_facts::ConversionKey>,

    /// Semantic fact NUM-USIZE-TO-INT (ADR-0028): `usize` values stored where another integer width is
    /// required (`out.push(i + 1)` into `Vec<int>`), converted at the expression (by
    /// `numeric_facts::conversion_key`).
    pub usize_conversions: std::collections::BTreeMap<crate::ir::numeric_facts::ConversionKey, crate::ir::safety_type::BaseType>,

    /// Semantic fact `last_use` (C6, ADR-0017): identifier reads (by node identity) after which
    /// the binding is never read again on any path.
    pub last_uses: std::collections::BTreeSet<usize>,

    /// Inline modules containing the definition (`AnalyzedFunction::module_path`): with `name`, its identity (C3).
    pub module_path: Vec<String>,

    /// CLONE-BORROWED-TO-OWNED (C6, `clone_facts`): returned field projections of a parameter
    /// (candidates, by node, with the root) and, after the solver, those whose root is borrowed.
    pub returned_fields: std::collections::BTreeMap<usize, String>,
    pub clone_sites: std::collections::BTreeMap<usize, String>,
    /// CLONE-BORROWED-TO-OWNED for elements (`clone_facts::owned_element_reads`): element reads
    /// consumed as owned values, by node, with the root binding. Non-Copy elements are cloned.
    pub element_reads: std::collections::BTreeMap<usize, String>,
    /// CLONE-USE-AFTER-MOVE for partial moves (`clone_facts::field_copy_sites`): field paths copied
    /// because their binding is read again after the statement, by node, with the binding.
    pub field_copy_sites: std::collections::BTreeMap<usize, String>,
}

impl IrFunction {
    /// The solver type of the binding a read names, when the name is bound more than once with different types.
    pub fn use_local_type(&self, expr: &crate::parser::Expression<'_>) -> Option<&SafetyType> {
        let crate::parser::Expression::Identifier { location: Some(l), .. } = expr else { return None };
        self.use_local_types.get(&(l.line, l.column))
    }

    /// Append `stage` to each parameter's trail when its ownership differs from the last entry.
    pub fn record_ownership_stage(&mut self, stage: &'static str) {
        for (name, st) in &self.param_types {
            let trail = self.ownership_trail.entry(name.clone()).or_default();
            let changed = trail.last().is_none_or(|(_, last)| {
                std::mem::discriminant(last) != std::mem::discriminant(&st.ownership)
            });
            if changed {
                trail.push((stage, st.ownership.clone()));
            }
        }
    }
}

/// Convert a parser `Type` to an IR `BaseType`.
/// References/MutableReferences are stripped — ownership lives in `OwnedType`.
pub fn parser_type_to_base_type(ty: &Type) -> BaseType {
    match ty {
        // Windjammer `int` lowers to Rust `i64` (see codegen::rust::types).
        Type::Int => BaseType::I64,
        Type::Int32 => BaseType::I32,
        // `uint` is the unsigned counterpart of `int` (SPEC-TYP-001): u64, as the Rust backend spells it.
        Type::Uint => BaseType::U64,
        Type::Float => BaseType::F64,
        Type::Bool => BaseType::Bool,
        Type::String => BaseType::String,
        Type::Custom(name) => match name.as_str() {
            "i8" => BaseType::I8,
            "i16" => BaseType::I16,
            "i32" => BaseType::I32,
            "i64" => BaseType::I64,
            "i128" => BaseType::I128,
            "u8" => BaseType::U8,
            "u16" => BaseType::U16,
            "u32" => BaseType::U32,
            "u64" => BaseType::U64,
            "u128" => BaseType::U128,
            "f32" => BaseType::F32,
            "f64" => BaseType::F64,
            "bool" => BaseType::Bool,
            "char" => BaseType::Char,
            "isize" => BaseType::Isize,
            "usize" => BaseType::Usize,
            "String" | "string" => BaseType::String,
            "()" => BaseType::Unit,
            _ => BaseType::Custom(name.clone()),
        },
        Type::Generic(_) => BaseType::Inferred,
        Type::Parameterized(name, args) => {
            let base_name = name.rsplit("::").next().unwrap_or(name);
            match base_name {
                base if crate::type_classification::type_name_leaf(base) == "Vec"
                    && args.len() == 1 =>
                {
                    BaseType::Vec(Box::new(parser_type_to_base_type(&args[0])))
                }
                "Option" if args.len() == 1 => {
                    BaseType::Option(Box::new(parser_type_to_base_type(&args[0])))
                }
                "Result" if args.len() == 2 => BaseType::Result(
                    Box::new(parser_type_to_base_type(&args[0])),
                    Box::new(parser_type_to_base_type(&args[1])),
                ),
                base if crate::type_classification::is_map_type_name(base) && args.len() == 2 => {
                    BaseType::HashMap(
                        Box::new(parser_type_to_base_type(&args[0])),
                        Box::new(parser_type_to_base_type(&args[1])),
                    )
                }
                _ => BaseType::Custom(name.clone()),
            }
        }
        Type::Associated(base, _assoc) => BaseType::Custom(base.clone()),
        Type::TraitObject(name) => BaseType::TraitObject(name.clone()),
        Type::ImplTrait(name) => BaseType::ImplTrait(name.clone()),
        Type::Option(inner) => BaseType::Option(Box::new(parser_type_to_base_type(inner))),
        Type::Result(ok, err) => BaseType::Result(
            Box::new(parser_type_to_base_type(ok)),
            Box::new(parser_type_to_base_type(err)),
        ),
        Type::Vec(inner) => BaseType::Vec(Box::new(parser_type_to_base_type(inner))),
        Type::Array(inner, size) => {
            BaseType::Array(Box::new(parser_type_to_base_type(inner)), *size)
        }
        Type::Reference(inner) | Type::MutableReference(inner) => parser_type_to_base_type(inner),
        Type::RawPointer { mutable, pointee } => BaseType::RawPointer {
            mutable: *mutable,
            inner: Box::new(parser_type_to_base_type(pointee)),
        },
        Type::Tuple(elems) => BaseType::Tuple(elems.iter().map(parser_type_to_base_type).collect()),
        Type::Infer => BaseType::Inferred,
        Type::FunctionPointer {
            params: fn_params,
            return_type,
        }
        | Type::ClosureTrait {
            params: fn_params,
            return_type,
            ..
        } => BaseType::FunctionPointer {
            params: fn_params.iter().map(parser_type_to_base_type).collect(),
            return_type: Box::new(
                return_type
                    .as_ref()
                    .map(|rt| parser_type_to_base_type(rt))
                    .unwrap_or(BaseType::Unit),
            ),
        },
    }
}

impl IrFunction {
    /// Bridge from the existing `AnalyzedFunction` — lossless conversion.
    /// Maps all analyzer data into typed IR representation.
    pub fn from_analyzed(analyzed: &AnalyzedFunction<'_>) -> Self {
        let name =
            ir_function_name_from_decl(&analyzed.decl.name, analyzed.decl.parent_type.as_deref());

        let mut region_counter: u32 = 1;

        let _inferred_types_by_index: HashMap<usize, &Type> = analyzed
            .decl
            .parameters
            .iter()
            .enumerate()
            .map(|(i, p)| (i, &p.type_))
            .collect();

        let inferred_type_overrides: HashMap<String, &Type> = analyzed
            .inferred_param_types
            .iter()
            .enumerate()
            .filter_map(|(i, ty)| {
                analyzed
                    .decl
                    .parameters
                    .get(i)
                    .map(|p| (p.name.clone(), ty))
            })
            .collect();

        let mut param_types: HashMap<String, SafetyType> = analyzed
            .decl
            .parameters
            .iter()
            .map(|param| {
                let param_name = param.name.clone();
                let mode = ownership_mode_from_param_type(&param.type_);
                let analyzer_own = analyzed.inferred_ownership.get(&param_name).copied();
                let mut ownership =
                    if matches!(param.type_, Type::Reference(_) | Type::MutableReference(_)) {
                        ownership_mode_to_owned_type(mode, &mut region_counter)
                    } else if param_ownership_seed_is_copy(&param.type_) {
                        match analyzer_own {
                            Some(crate::analyzer::OwnershipMode::Borrowed) => {
                                let r = Region::fresh(region_counter);
                                region_counter += 1;
                                OwnedType::Ref(r)
                            }
                            Some(crate::analyzer::OwnershipMode::MutBorrowed) => {
                                let r = Region::fresh(region_counter);
                                region_counter += 1;
                                OwnedType::MutRef(r)
                            }
                            _ => OwnedType::Owned,
                        }
                    } else {
                        match analyzer_own {
                            Some(crate::analyzer::OwnershipMode::Borrowed) => {
                                let r = Region::fresh(region_counter);
                                region_counter += 1;
                                OwnedType::Ref(r)
                            }
                            Some(crate::analyzer::OwnershipMode::MutBorrowed) => {
                                let r = Region::fresh(region_counter);
                                region_counter += 1;
                                OwnedType::MutRef(r)
                            }
                            _ => OwnedType::Owned,
                        }
                    };

                // Mutated parameters must be MutRef even if ownership inference lagged.
                // Returned parameters stay owned (e.g. `mut clip: T` → `clip` at end of fn).
                if analyzed.mutated_parameters.contains(&param_name)
                    && !analyzed.returned_parameters.contains(&param_name)
                {
                    let r = Region::fresh(region_counter);
                    region_counter += 1;
                    ownership = OwnedType::MutRef(r);
                }

                let base = if let Some(ty) = inferred_type_overrides.get(&param_name) {
                    parser_type_to_base_type(ty)
                } else {
                    parser_type_to_base_type(&param.type_)
                };

                let safety = SafetyType {
                    base,
                    ownership,
                    effects: crate::ir::safety_type::EffectSet::pure(),
                    taint: crate::ir::safety_type::TaintStatus::Clean,
                    const_eval: crate::ir::safety_type::ConstEval::Runtime,
                    exec_mode: None,
                };
                (param_name, safety)
            })
            .collect();

        // An implicit receiver (a method that uses `self` without declaring it) is a parameter of the IR too, so the
        // solver decides its mode from the body as for a declared one.
        if let Some(mode) = implicit_self_mode(analyzed) {
            let mut receiver = SafetyType::owned(parser_type_to_base_type(&Type::Custom(analyzed.decl.parent_type.clone().unwrap_or_default())));
            receiver.ownership = ownership_mode_to_owned_type(mode, &mut region_counter);
            param_types.insert("self".to_string(), receiver);
        }

        let return_base = analyzed
            .decl
            .return_type
            .as_ref()
            .map(parser_type_to_base_type)
            .unwrap_or(BaseType::Unit);
        let return_type = SafetyType::owned(return_base);

        let optimizations = OptimizationHints::from_analyzed(analyzed);
        let params: Vec<&str> = analyzed.decl.parameters.iter().map(|p| p.name.as_str()).collect();

        IrFunction {
            name,
            param_types,
            return_type,
            mutated_locals: analyzed.mutated_variables.clone(),
            mutated_params: analyzed.mutated_parameters.clone(),
            str_ref_params: analyzed.str_ref_optimizable_params.clone(),
            optimizations,
            local_types: HashMap::new(),
            body: Vec::new(),
            ownership_trail: std::collections::BTreeMap::new(),
            module_path: analyzed.module_path.clone(),
            literal_widths: std::collections::BTreeMap::new(),
            solver_i64_locals: std::collections::BTreeSet::new(),
            solver_local_widths: std::collections::BTreeMap::new(),
            use_widths: std::collections::BTreeMap::new(),
            use_local_types: Default::default(),
            index_source_widths: std::collections::BTreeMap::new(),
            operand_widths: std::collections::BTreeMap::new(),
            mixed_widths: std::collections::BTreeMap::new(),
            unsettled: std::collections::BTreeSet::new(),
            usize_conversions: std::collections::BTreeMap::new(),
            last_uses: crate::ir::liveness::last_uses(&params, &analyzed.decl.body),
            returned_fields: crate::ir::clone_facts::returned_param_fields(
                &params,
                &analyzed.decl.body,
                analyzed.decl.return_type.as_ref().is_some_and(|t| {
                    !matches!(t, crate::parser::Type::Reference(_) | crate::parser::Type::MutableReference(_))
                }),
            ),
            clone_sites: std::collections::BTreeMap::new(),
            // A function returning `&T` returns the element by reference (`fn get(self, i) -> &Item { self.items[i] }`).
            element_reads: crate::ir::clone_facts::owned_element_reads(&analyzed.decl.body, analyzed.decl.return_type.as_ref().is_none_or(|t| !matches!(t, crate::parser::Type::Reference(_) | crate::parser::Type::MutableReference(_)))),
            field_copy_sites: crate::ir::clone_facts::field_copy_sites(
                &analyzed.decl.body,
                &crate::ir::liveness::read_after(&params, &analyzed.decl.body, false),
            ),
        }
    }
}

/// A single IR node in the function body (future use).
/// During Phase 1 the body is not represented in the IR — codegen still reads
/// the AST directly. Phase 2+ will add expression-level IR nodes.
#[derive(Debug, Clone)]
pub struct IrNode {
    pub kind: IrNodeKind,
    pub safety_type: SafetyType,
}

/// IR node kinds (will expand significantly in Phase 2+).
#[derive(Debug, Clone)]
pub enum IrNodeKind {
    /// Placeholder for the current AST-direct codegen path.
    AstPassthrough,
    /// A call expression with resolved signature.
    Call { callee: String, args: Vec<IrNode> },
    /// A local variable binding.
    Let { name: String, mutable: bool },
    /// A field access.
    FieldAccess { base: Box<IrNode>, field: String },
}
