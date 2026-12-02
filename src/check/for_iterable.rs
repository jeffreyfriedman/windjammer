//! `WJ0210`: a `for` loop over a value whose declared type has no iteration protocol (`for x in Instant::now()`,
//! `for i in 5`, a project struct that implements no iterator). The compiled build rejects it with rustc's
//! "is not an iterator" and the interpreter used to overflow its stack walking it.
//!
//! The type is known only from a declaration, never guessed from a name: a parameter or `let` annotation, a project
//! function's declared return, an associated function's declared return (project `impl` or `std/rust_core.wji`), a
//! struct literal, a numeric or boolean literal, or a local bound once from one of those. A type is judged only when
//! it is a scalar, a project struct or enum that no `impl` gives an iteration method or an unknown trait, or a std
//! surface type that declares no iteration method. Everything else (lists, maps, sets, ranges, strings, iterators,
//! `Option`, `Result`, user iterators, generics, aliases, unknown types) is never reported.

use super::front::Parsed;
use super::locate::Locator;
use super::match_variants::Binds;
use super::semantic::{walk_block, Index, Visitor};
use crate::diagnostics::{Diagnostic, SourceIndex};
use crate::parser::ast::core::{Expression, FunctionDecl, Item, Parameter, Pattern, Statement};
use crate::parser::ast::literals::Literal;
use crate::parser::Type;
use std::collections::HashMap;

pub const CODE: &str = "WJ0210";

/// Methods that give a type an iteration protocol of its own (or adapters only an iterator has).
const ITERATION_METHODS: [&str; 8] = ["next", "iter", "iter_mut", "into_iter", "map", "filter", "collect", "enumerate"];

pub fn run(parsed: &[&Parsed], idx: &Index, out: &mut Vec<Diagnostic>) {
    for p in parsed {
        let six = SourceIndex::new(p.file.clone(), &p.text);
        let mut w = Loops { idx, loc: Locator::new(&six), known: HashMap::new(), bound: HashMap::new(), out: &mut *out };
        w.items(&p.program.items);
    }
}

struct Loops<'a, 'o> {
    idx: &'a Index,
    loc: Locator<'a>,
    /// Locals of the current function bound exactly once, with the type their declaration gives them.
    known: HashMap<String, Type>,
    bound: HashMap<String, usize>,
    out: &'o mut Vec<Diagnostic>,
}

/// The name a declared type is shown as, when it has no iteration protocol.
fn non_iterable(idx: &Index, t: &Type) -> Option<String> {
    match t {
        Type::Int => Some("int".into()),
        Type::Int32 => Some("i32".into()),
        Type::Uint => Some("uint".into()),
        Type::Float => Some("float".into()),
        Type::Bool => Some("bool".into()),
        Type::Reference(t) | Type::MutableReference(t) => non_iterable(idx, t),
        Type::Custom(n) => {
            let leaf = crate::type_classification::type_name_leaf(n);
            let methods = idx.methods.get(leaf);
            let project = match (idx.structs.get(leaf).map(Vec::as_slice), idx.enums.contains(leaf)) {
                (Some([s]), false) => !s.generic,
                (None, true) => true,
                _ => false,
            };
            if project {
                let gives_iteration = ITERATION_METHODS.iter().any(|m| methods.is_some_and(|ms| ms.contains(*m)) || idx.blanket_methods.contains(*m));
                return (!gives_iteration && !idx.opaque_impls.contains(leaf)).then(|| leaf.to_string());
            }
            if idx.types.contains(leaf) {
                return None;
            }
            let core = crate::ir::stdlib_tables::shared_core_surface();
            let plain = core.declares_type(leaf) && !crate::typing::core_surface::is_element_container(leaf) && !ITERATION_METHODS.iter().any(|m| core.has(leaf, m));
            plain.then(|| leaf.to_string())
        }
        _ => None,
    }
}

impl Loops<'_, '_> {
    fn items(&mut self, items: &[Item<'_>]) {
        for item in items {
            match item {
                Item::Function { decl, .. } => self.function(decl),
                Item::Impl { block, .. } => block.functions.iter().for_each(|f| self.function(f)),
                Item::Trait { decl, .. } => {
                    for m in &decl.methods {
                        if let Some(body) = &m.body {
                            self.scope(&m.parameters, body);
                        }
                    }
                }
                Item::Mod { items, .. } => self.items(items),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &FunctionDecl<'_>) {
        self.scope(&f.parameters, &f.body);
    }

    fn scope(&mut self, parameters: &[Parameter<'_>], body: &[&Statement<'_>]) {
        self.bound.clear();
        self.known.clear();
        for p in parameters {
            *self.bound.entry(p.name.clone()).or_default() += 1;
        }
        walk_block(&mut Binds(&mut self.bound), body);
        for p in parameters {
            if self.bound.get(&p.name) == Some(&1) {
                self.known.insert(p.name.clone(), p.type_.clone());
            }
        }
        walk_block(self, body);
    }

    /// The type `e` is declared to have.
    fn type_of(&self, e: &Expression<'_>) -> Option<Type> {
        match e {
            Expression::Literal { value, .. } => match value {
                Literal::Int(_) | Literal::IntSuffixed(..) | Literal::Wide(_) => Some(Type::Int),
                Literal::Float(_) => Some(Type::Float),
                Literal::Bool(_) => Some(Type::Bool),
                _ => None,
            },
            Expression::Identifier { name, .. } => self.known.get(name).cloned(),
            Expression::StructLiteral { name, .. } => Some(Type::Custom(name.clone())),
            Expression::Call { function: Expression::Identifier { name, .. }, .. } => {
                if let Some((head, func)) = name.rsplit_once("::") {
                    if head.contains("::") || self.bound.contains_key(head) {
                        return None;
                    }
                    if let Some(sigs) = self.idx.method_sigs.get(&(head.to_string(), func.to_string())) {
                        let [info] = sigs.as_slice() else { return None };
                        return match info.ret.as_ref()? {
                            _ if info.generic => None,
                            Type::Custom(n) if n == "Self" => Some(Type::Custom(head.to_string())),
                            t => Some(t.clone()),
                        };
                    }
                    if self.idx.types.contains(head) {
                        return None;
                    }
                    let core = crate::ir::stdlib_tables::shared_core_surface();
                    let (type_generics, method_generics, _, ret) = core.declared_static(head, func)?;
                    return (type_generics.is_empty() && method_generics.is_empty()).then_some(ret).flatten();
                }
                if self.bound.contains_key(name) {
                    return None;
                }
                let Some([info]) = self.idx.fns.get(name).map(Vec::as_slice) else { return None };
                if info.generic {
                    return None;
                }
                info.ret.clone()
            }
            _ => None,
        }
    }
}

impl Visitor for Loops<'_, '_> {
    fn stmt(&mut self, s: &Statement<'_>) {
        match s {
            Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_, value, .. } if self.bound.get(n) == Some(&1) => {
                let t = match type_ {
                    Some(t) => Some(t.clone()),
                    None => self.type_of(value),
                };
                if let Some(t) = t {
                    self.known.insert(n.clone(), t);
                }
            }
            Statement::For { iterable, location, .. } => {
                let Some(t) = self.type_of(iterable) else { return };
                let Some(shown) = non_iterable(self.idx, &t) else { return };
                let mut d = Diagnostic::error(CODE, format!("`for` loop over a `{shown}`, which is not iterable"));
                if let Some(sp) = self.loc.word(location, "for") {
                    d = d.at(sp.with_label(format!("the loop's value is a `{shown}`, a type with no iteration protocol")));
                }
                d = d.with_help("loop over a list, a map, a set, a range (`0..n`) or an iterator; to repeat a body n times write `for i in 0..n`, to watch a clock write a `while` loop".to_string());
                self.out.push(d);
            }
            _ => {}
        }
    }
}
