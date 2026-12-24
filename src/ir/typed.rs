//! The typed IR, part 1 (one front end): every expression of a module with its static type and, for a read of a
//! place, whether it shares, changes, moves or copies the value. Shadow only: nothing refuses or compiles from it.
//! The types come from `typing::expr_types`; this module gives that pass what the IR's own solver and ownership facts
//! decided, in value terms (no borrow, no copy call, no conversion spelling of an output language).

use super::context::analyze_and_lower;
use super::node::{ir_function_name_from_decl, IrFunction};
use super::safety_type::{BaseType, OwnedType};
use crate::analyzer::AnalyzedFunction;
use crate::parser::ast::core::Item;
use crate::parser::ast::types::TypeParam;
use crate::parser::{Program, Type};
use crate::typing::core_surface::CoreSurface;
use crate::typing::declarations::Declarations;
use crate::typing::expr_types::{type_constant, type_function};
use crate::typing::typed_body::{ParamUses, Solved, TypedBody, Use};
use crate::typing::value_type::{Core, ValueType, Why};
use std::collections::{BTreeMap, HashMap};

/// The typed bodies of a module: each function (`name` or `Type::name`) and constant.
pub struct TypedModule {
    pub bodies: Vec<(String, TypedBody)>,
}

impl TypedModule {
    /// How many expressions have no full static type, by reason.
    pub fn opaque(&self) -> BTreeMap<Why, usize> {
        let mut counts = BTreeMap::new();
        for why in self
            .bodies
            .iter()
            .flat_map(|(_, b)| b.values())
            .filter_map(|e| e.ty.opaque())
        {
            *counts.entry(why).or_default() += 1;
        }
        counts
    }

    pub fn expressions(&self) -> usize {
        self.bodies.iter().map(|(_, b)| b.len()).sum()
    }
}

/// Type every expression of `program`.
pub fn type_module(program: &Program<'_>) -> Result<TypedModule, String> {
    let context = analyze_and_lower(program).map_err(|e| e.to_string())?;
    let declarations = Declarations::of(program);
    let core = CoreSurface::parse();
    let mut outer = HashMap::new();
    impl_parameters(&program.items, &mut outer);
    let functions = &context.module.functions;
    let uses: ParamUses = context
        .analyzed
        .iter()
        .zip(functions)
        .map(|(a, f)| (qualified(a), parameter_uses(a, f)))
        .collect();
    let mut bodies = Vec::new();
    for (a, f) in context.analyzed.iter().zip(functions) {
        let of = a
            .decl
            .parent_type
            .as_ref()
            .and_then(|p| outer.get(p))
            .copied()
            .unwrap_or(&[]);
        bodies.push((
            qualified(a),
            type_function(
                &declarations,
                &core,
                &uses,
                &solved(a, f, &declarations),
                &a.decl,
                of,
            ),
        ));
    }
    constants(&program.items, &mut |name, ty, value| {
        bodies.push((
            name.to_string(),
            type_constant(&declarations, &core, &uses, ty, value),
        ))
    });
    Ok(TypedModule { bodies })
}

fn qualified(a: &AnalyzedFunction<'_>) -> String {
    ir_function_name_from_decl(&a.decl.name, a.decl.parent_type.as_deref())
}

/// The type parameters of each type's `impl` blocks.
fn impl_parameters<'p>(items: &'p [Item<'_>], out: &mut HashMap<String, &'p [TypeParam]>) {
    for item in items {
        match item {
            Item::Impl { block, .. } if !block.type_params.is_empty() => {
                out.insert(block.type_name.clone(), &block.type_params);
            }
            Item::Mod { items, .. } => impl_parameters(items, out),
            _ => {}
        }
    }
}

fn constants<'p, 'ast>(
    items: &'p [Item<'ast>],
    f: &mut dyn FnMut(&'p str, &'p Type, &'p crate::parser::Expression<'ast>),
) {
    for item in items {
        match item {
            Item::Const {
                name, type_, value, ..
            }
            | Item::Static {
                name, type_, value, ..
            } => f(name, type_, value),
            Item::Mod { items, .. } => constants(items, f),
            _ => {}
        }
    }
}

/// What a function does with each parameter, by the solver's decision for it.
fn parameter_uses(a: &AnalyzedFunction<'_>, f: &IrFunction) -> Vec<Use> {
    let receiver = f.param_types.contains_key("self").then_some("self");
    let named = a
        .decl
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .filter(|n| *n != "self");
    let mode = |n: &str| match f.param_types.get(n).map(|t| &t.ownership) {
        Some(OwnedType::MutRef(_)) => Use::Changed,
        Some(OwnedType::Owned) => Use::Moved,
        _ => Use::Shared,
    };
    receiver.into_iter().chain(named).map(mode).collect()
}

fn solved(a: &AnalyzedFunction<'_>, f: &IrFunction, declarations: &Declarations) -> Solved {
    let ty = |t: &BaseType| value_type(t, declarations);
    let mut s = Solved {
        last_reads: f.last_uses.clone(),
        ..Solved::default()
    };
    s.literals = f.literal_widths.iter().map(|(k, t)| (*k, ty(t))).collect();
    s.locals = BTreeMap::from_iter(f.local_types.clone())
        .iter()
        .map(|(n, t)| (n.clone(), ty(&t.base)))
        .filter(|(_, t)| !t.is_number())
        .collect();
    s.locals.extend(
        f.solver_local_widths
            .iter()
            .map(|(n, t)| (n.clone(), ty(t))),
    );
    s.reads = f
        .use_local_types
        .iter()
        .map(|(k, t)| (*k, ty(&t.base)))
        .filter(|(_, t)| !t.is_number())
        .collect();
    s.reads
        .extend(f.use_widths.iter().map(|(k, t)| (*k, ty(t))));
    s.conversions = f
        .index_source_widths
        .iter()
        .map(|(k, t)| (*k, ty(t)))
        .collect();
    s.conversions.extend(
        f.usize_conversions
            .iter()
            .map(|((l, c, _), t)| ((*l, *c), ty(t))),
    );
    let borrowed = |n: &&str| {
        f.param_types
            .get(*n)
            .is_some_and(|t| matches!(t.ownership, OwnedType::Ref(_) | OwnedType::MutRef(_)))
    };
    s.kept_by_caller = a
        .decl
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .chain(["self"])
        .filter(borrowed)
        .map(str::to_string)
        .collect();
    s.copies = f
        .clone_sites
        .keys()
        .chain(f.element_reads.keys())
        .chain(f.field_copy_sites.keys())
        .copied()
        .collect();
    s
}

/// A solver type in value terms.
fn value_type(t: &BaseType, d: &Declarations) -> ValueType {
    let of = |t: &BaseType| Box::new(value_type(t, d));
    match t {
        BaseType::Unit => ValueType::Unit,
        BaseType::Bool => ValueType::Bool,
        BaseType::Char => ValueType::Char,
        BaseType::String => ValueType::Text,
        BaseType::Usize => ValueType::INDEX,
        BaseType::Isize => ValueType::number("isize").expect("a number type"),
        BaseType::I8
        | BaseType::I16
        | BaseType::I32
        | BaseType::I64
        | BaseType::I128
        | BaseType::U8
        | BaseType::U16
        | BaseType::U32
        | BaseType::U64
        | BaseType::U128
        | BaseType::F32
        | BaseType::F64 => {
            ValueType::number(&format!("{t:?}").to_lowercase()).expect("a number type")
        }
        BaseType::Custom(n) => d.read(&Type::Custom(n.clone()), &[], None),
        BaseType::Vec(t) => ValueType::List(of(t)),
        BaseType::Array(t, n) => ValueType::FixedList(of(t), *n),
        BaseType::Option(t) => ValueType::Optional(of(t)),
        BaseType::Result(t, e) => ValueType::Outcome(of(t), of(e)),
        BaseType::HashMap(k, v) => ValueType::Core(Core::Map, vec![*of(k), *of(v)]),
        BaseType::Tuple(ts) => ValueType::Tuple(ts.iter().map(|t| *of(t)).collect()),
        BaseType::Fn(params, result)
        | BaseType::FunctionPointer {
            params,
            return_type: result,
        } => ValueType::Function {
            params: params.iter().map(|t| *of(t)).collect(),
            result: of(result),
        },
        BaseType::TraitObject(_) | BaseType::ImplTrait(_) => ValueType::Opaque(Why::Trait),
        BaseType::RawPointer { .. } | BaseType::Simd { .. } => ValueType::Opaque(Why::BackendType),
        BaseType::TypeVar(_) | BaseType::Inferred => ValueType::Opaque(Why::Unfixed),
    }
}
