//! WJ0212 (SPEC-OWN-004): a function that changes a parameter is reached through a value.
//!
//! A direct call hands the function the caller's variable. A call through a value (a function held in a local, a
//! field or a collection, or given to a parameter of a function type) hands over a value of its own, on every
//! engine, so the caller would never see the change. The same is true of a closure's parameter: a change of it
//! reaches the caller's variable only where the closure declares it `edit` (`|edit v: T|`) or a loop hands the item
//! over (`for x in mut v`).
//!
//! An `edit` parameter is in the function's type (design 2.4): a function that has one is a value only where the
//! type it is given says `edit` at that place (`fn apply(f: fn(edit Vec<int>), ..)`), so the call through it says
//! `edit` too. Anywhere else (a local of no declared type, a `fn(P)` formal, a field, a core method) the change would
//! be lost, and it is the same error as an inferred receiver change.

use super::facts::{Callable, Facts};
use super::types::{self, strip_refs};
use super::walk::{place_root, Binding, Change, Found, Kind, Walker};
use crate::check::front::Parsed;
use crate::diagnostics::{Diagnostic, SourceIndex, Span};
use crate::parser::ast::core::{Expression, FunctionDecl, Item};
use crate::parser::{SourceLocation, Type};
use crate::type_classification::type_name_leaf;
use std::collections::{HashMap, HashSet};

/// The registry code.
pub const CODE: &str = "WJ0212";

/// A function as one file declares it.
#[derive(Debug, Clone)]
pub struct Declared {
    pub file: String,
    /// What it changes whatever the value's type: `self` for an inferred receiver change.
    pub changes: Vec<String>,
    /// Its `edit` parameters: name and place among the parameters after `self`.
    pub edits: Vec<(String, usize)>,
}

impl Declared {
    /// An `edit` parameter is part of the function's type (`fn(edit Vec<int>)`), so a value of that type changes it
    /// through `f(edit v)`; an inferred receiver change is lost through any value.
    pub fn new(file: &str, decl: &FunctionDecl<'_>, c: &Callable) -> Self {
        let values = decl.parameters.iter().filter(|p| p.name != "self");
        let lent = values
            .zip(&c.lends_param)
            .filter(|(p, lends)| **lends && !crate::parser::edit_marker::is_edit_parameter(p))
            .map(|(p, _)| p.name.clone());
        let edits = decl
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .enumerate()
            .filter(|(_, p)| crate::parser::edit_marker::is_edit_parameter(p))
            .map(|(i, p)| (p.name.clone(), i))
            .collect();
        let receiver = c.changes_receiver.then(|| "self".to_string());
        Declared {
            file: file.to_string(),
            changes: receiver.into_iter().chain(lent).collect(),
            edits,
        }
    }
}

/// Every function with a body of the program by `(owner, name)`.
pub type Declarations = HashMap<(Option<String>, String), Vec<Declared>>;

/// The file a walk is in: what a bare name means there.
pub struct Scope {
    file: String,
    imports: HashMap<String, String>,
}

/// How a closure is called.
#[derive(Debug, Clone)]
pub enum Contract {
    /// Held, stored or returned: its parameters are values of the call.
    ByValue,
    /// Given to a formal of this closure type of the program.
    Formal(Vec<Type>),
    /// Given to a core method's formal of this closure type.
    Core(Vec<Type>),
}

/// What one walk finds.
#[derive(Default)]
pub struct Values<'f> {
    scope: Option<&'f Scope>,
    contracts: HashMap<usize, Contract>,
    functions: Vec<(String, String, SourceLocation)>,
    closures: Vec<Found>,
    /// Every function and method name read as a value, by its last path segment ([`used_as_values`]).
    named: Option<HashSet<String>>,
}

fn key(e: &Expression<'_>) -> usize {
    std::ptr::from_ref(e).cast::<()>() as usize
}

/// The parameter types of a closure or function type (through references, `Box`, `Option` and the like).
fn closure_params(t: &Type) -> Option<&Vec<Type>> {
    match strip_refs(t) {
        Type::FunctionPointer { params, .. } | Type::ClosureTrait { params, .. } => Some(params),
        Type::Option(t) | Type::Vec(t) | Type::Array(t, _) => closure_params(t),
        Type::Parameterized(_, args) => args.iter().find_map(closure_params),
        _ => None,
    }
}

impl Values<'_> {
    fn expect(&mut self, e: &Expression<'_>, contract: Contract) {
        // a closure, or a name that may be a function
        if self.scope.is_some()
            && matches!(
                e,
                Expression::Closure { .. } | Expression::Identifier { .. }
            )
        {
            self.contracts.entry(key(e)).or_insert(contract);
        }
    }

    /// `e` is held, stored, returned or called in place.
    pub(super) fn expect_by_value(&mut self, e: &Expression<'_>) {
        self.expect(e, Contract::ByValue);
    }

    /// `e` is a value of the declared type `t`.
    pub(super) fn expect_formal(&mut self, t: Option<&Type>, e: &Expression<'_>) {
        if let Some(params) = t.and_then(closure_params) {
            self.expect(e, Contract::Formal(params.clone()));
        }
    }

    pub(super) fn contract_of(&self, e: &Expression<'_>) -> Option<Contract> {
        self.contracts.get(&key(e)).cloned()
    }

    pub(super) fn closure_changed(&mut self, found: Found) {
        self.closures.push(found);
    }
}

impl<'f> Walker<'f> {
    fn in_scope(mut self, scope: &'f Scope) -> Self {
        self.values.scope = Some(scope);
        self
    }

    /// The closures among `arguments` go to the formals of `owner::name`.
    pub(super) fn function_takes(&mut self, owner: Option<&str>, name: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        if self.values.scope.is_none() {
            return;
        }
        let owner = owner.filter(|o| self.facts.types.contains(type_name_leaf(o)));
        if let Some(formals) = self.facts.formals(owner, name) {
            for (i, (label, a)) in arguments.iter().enumerate() {
                let t = match label {
                    Some(l) => formals.iter().find(|(n, _)| n == l),
                    None => formals.get(i),
                };
                self.values.expect_formal(t.map(|(_, t)| t), a);
            }
        }
    }

    /// `arguments` go to the core method `recv.method`, which takes `formals` here: a closure it declares it calls, one
    /// given for a type parameter (`push(T)`) it keeps.
    pub(super) fn core_takes(&mut self, recv: &Type, method: &str, formals: &[Type], arguments: &[(Option<String>, &Expression<'_>)]) {
        let Some(core) = self.facts.core.filter(|_| self.values.scope.is_some()) else { return };
        let Some((_, _, declared, _)) = crate::typing::core_surface::surface_type_name(recv).and_then(|n| core.declared(n, method)) else { return };
        for ((own, t), (_, a)) in declared.iter().zip(formals).zip(arguments) {
            match closure_params(own).and(closure_params(t)) {
                Some(params) => self.values.expect(a, Contract::Core(params.clone())),
                None => self.values.expect_by_value(a),
            }
        }
    }

    /// `value` is stored in `field` of the struct `name`.
    pub(super) fn field_takes(&mut self, name: &str, field: &str, value: &Expression<'_>) {
        let t = self.facts.fields.get(type_name_leaf(name)).and_then(|fs| fs.get(field));
        self.values.expect_formal(t, value);
    }

    /// Bind the closure parameter written `text` (`x`, `x: P`, `(k, v)`), the `i`th of its closure.
    pub(super) fn closure_parameter(&mut self, text: &str, i: usize, contract: &Option<Contract>) {
        let (pattern, annotation) = text.split_once(':').map_or((text, None), |(p, t)| (p, Some(t.trim())));
        let formal = match contract {
            Some(Contract::Formal(ts) | Contract::Core(ts)) => ts.get(i),
            _ => None,
        };
        // `|edit x: P|` (written `x: &mut P` in the closure's text): its changes are the caller's, as a function's are
        // and so are those of one given to a function type that says `edit` there (`fn(edit P)`)
        let edit = annotation.is_some_and(|t| t.trim_start().starts_with("&mut"))
            || matches!((contract, formal), (Some(Contract::Formal(_)), Some(Type::MutableReference(_))));
        let watched = !edit && match contract {
            Some(Contract::ByValue | Contract::Formal(_)) => true,
            // the item of `iter_mut` is the caller's own, an owned one (`fold`, `into_iter().map`) the closure's; a
            // shared one can take no change
            Some(Contract::Core(_)) => matches!(formal, Some(Type::Reference(_))),
            None => false,
        };
        // a parameter may be a pattern such as `(k, v)`: bind every name in it
        for w in text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()) {
            let named = watched && pattern.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|n| n == w);
            let whole = named && pattern.trim() == w;
            let written = annotation.map(str::trim).filter(|t| self.facts.types.contains(type_name_leaf(t))).map(|t| Type::Custom(t.to_string()));
            let ty = if whole { written.or_else(|| formal.map(|t| strip_refs(t).clone())) } else { None };
            let kind = if named { Kind::Closure } else { Kind::Other };
            self.bind(Binding {
                name: w.to_string(),
                kind,
                declared_mut: false,
                ty,
                stmt_end: None,
                param: None,
            });
        }
    }

    /// The argument `a` is changed by `callee`: whatever its type, a closure's own parameter is changed with it.
    pub(super) fn closure_parameter_lent(&mut self, a: &Expression<'_>, callee: &str) {
        let a = match a {
            Expression::Unary {
                op: crate::parser::UnaryOp::MutRef,
                operand,
                ..
            } => *operand,
            other => other,
        };
        let Some((root, at)) = place_root(a) else { return };
        if self.lookup(root).is_some_and(|i| self.bindings[i].kind == Kind::Closure) {
            self.change(root, Change::Argument(callee.to_string()), at, true);
        }
    }

    /// `name` (the expression `e`) is read as a value: a function, when it is not a binding.
    pub(super) fn function_value(
        &mut self,
        e: &Expression<'_>,
        name: &str,
        location: &SourceLocation,
    ) {
        if self.lookup(name).is_some() {
            return;
        }
        if let Some(named) = &mut self.values.named {
            named.insert(type_name_leaf(name).to_string());
        }
        if self.values.scope.is_none() {
            return;
        }
        let (owner, f) = types::path_call(self.facts, name);
        let owner = match (owner, name.rsplit("::").nth(1)) {
            (None, Some("Self")) => self.self_type_name(),
            _ => owner.map(|o| type_name_leaf(o).to_string()),
        };
        let contract = self.values.contract_of(e);
        if let Some(changes) = self.changed_by(owner.as_deref(), f, name, contract.as_ref()) {
            let at = self.written_at(location);
            self.values.functions.push((f.to_string(), changes, at));
        }
    }

    /// `Type.method` written as a field of the type name.
    pub(super) fn method_value(
        &mut self,
        object: &Expression<'_>,
        field: &str,
        location: &SourceLocation,
    ) -> bool {
        let Expression::Identifier { name, .. } = object else {
            return false;
        };
        if self.lookup(name).is_some() {
            return false;
        }
        if let Some(named) = &mut self.values.named {
            named.insert(field.to_string());
        }
        if self.values.scope.is_none() {
            return false;
        }
        let owner = if name == "Self" {
            self.self_type_name()
        } else {
            Some(type_name_leaf(name).to_string())
        };
        let Some(changes) = owner
            .filter(|o| self.facts.types.contains(o))
            .and_then(|o| self.changed_by(Some(&o), field, field, None))
        else {
            return false;
        };
        let at = self.written_at(location);
        self.values.functions.push((field.to_string(), changes, at));
        true
    }

    /// The parameter the function `path` names here changes through a value given `contract`, when its declaration
    /// decides it: an inferred receiver change always, an `edit` parameter unless the value's declared function type
    /// says `edit` at its place.
    fn changed_by(
        &self,
        owner: Option<&str>,
        name: &str,
        path: &str,
        contract: Option<&Contract>,
    ) -> Option<String> {
        let scope = self.values.scope?;
        let all = self.facts.declared.get(&(owner.map(str::to_string), name.to_string()))?;
        let here: Vec<&Declared> = all.iter().filter(|d| d.file == scope.file).collect();
        let imported = scope.imports.get(path).map_or(path, String::as_str);
        let named: Vec<&Declared> = match imported.rsplit("::").nth(1).filter(|_| owner.is_none()) {
            Some(module) => all.iter().filter(|d| in_module(&d.file, module)).collect(),
            None => Vec::new(),
        };
        let candidates = match (here.is_empty(), named.is_empty()) {
            (_, false) => named,
            (false, true) => here,
            (true, true) => all.iter().collect(),
        };
        if let Some(first) = candidates
            .first()?
            .changes
            .first()
            .filter(|_| candidates.iter().all(|d| !d.changes.is_empty()))
        {
            return Some(first.clone());
        }
        let typed_edit = |i: usize| matches!(contract, Some(Contract::Formal(ts)) if matches!(ts.get(i), Some(Type::MutableReference(_))));
        let (first, _) = candidates
            .first()?
            .edits
            .iter()
            .find(|(_, i)| !typed_edit(*i))?;
        candidates
            .iter()
            .all(|d| d.edits.iter().any(|(_, i)| !typed_edit(*i)))
            .then(|| first.clone())
    }

    fn self_type_name(&self) -> Option<String> {
        match self.self_type.as_ref()? {
            Type::Custom(n) => Some(n.clone()),
            _ => None,
        }
    }
}

/// `file` is the module `module`: `module.wj` or `module/mod.wj`.
fn in_module(file: &str, module: &str) -> bool {
    let path = std::path::Path::new(file);
    let stem = |p: &std::path::Path| p.file_stem().map(|s| s.to_string_lossy().into_owned());
    match stem(path).as_deref() {
        Some("mod") => path.parent().and_then(stem).as_deref() == Some(module),
        Some(s) => s == module,
        None => false,
    }
}

fn walk(items: &[Item<'static>], w: &mut Walker<'_>) {
    for item in items {
        match item {
            Item::Function { decl, .. } => w.function(decl),
            Item::Impl { block, .. } => block.functions.iter().for_each(|f| w.function(f)),
            Item::Mod { items, .. } => walk(items, w),
            Item::Const { value, .. } | Item::Static { value, .. } => {
                w.values.expect_by_value(value);
                w.expr(value);
            }
            Item::Trait { decl, .. } => {
                for m in &decl.methods {
                    let Some(body) = &m.body else { continue };
                    w.body(&m.parameters, body);
                }
            }
            _ => {}
        }
    }
}

/// The names of the functions and methods the program reads as values, by their last path segment (an import's alias
/// counts as the name it stands for). A function of such a name may not lose its `edit`: the type it is given says it.
pub(super) fn used_as_values(parsed: &[&Parsed], facts: &Facts) -> HashSet<String> {
    let mut named = HashSet::new();
    for p in parsed {
        let mut w = Walker::new(facts);
        w.values.named = Some(HashSet::new());
        walk(&p.program.items, &mut w);
        let imports = crate::parser::use_imports::imported_paths(&p.program.items);
        for n in w.values.named.into_iter().flatten() {
            if let Some(path) = imports.get(&n) {
                named.insert(type_name_leaf(path).to_string());
            }
            named.insert(n);
        }
    }
    named
}

/// `WJ0212` diagnostics of every file.
pub fn run(parsed: &[&Parsed], facts: &Facts, out: &mut Vec<Diagnostic>) {
    for p in parsed.iter().filter(|p| !facts.unanalyzed.contains(&p.file)) {
        let scope = Scope { file: p.file.clone(), imports: crate::parser::use_imports::imported_paths(&p.program.items) };
        let mut w = Walker::new(facts).with_loop_mut(p.parser.loop_mut_bindings()).in_scope(&scope);
        walk(&p.program.items, &mut w);
        let ix = SourceIndex::new(p.file.clone(), &p.text);
        let loc = crate::check::locate::Locator::new(&ix);
        out.extend(w.values.functions.iter().filter_map(|(f, changed, at)| Some(function_diagnostic(f, changed, span(&ix, &loc, at, f)?))));
        out.extend(w.values.closures.iter().filter_map(|f| Some(closure_diagnostic(f, span(&ix, &loc, &f.at, &f.binding.name)?))));
    }
}

/// The word at `at`, or the place itself when the text there is not the word.
fn span(ix: &SourceIndex<'_>, loc: &crate::check::locate::Locator<'_>, at: &SourceLocation, word: &str) -> Option<Span> {
    loc.word(at, word).or_else(|| at.as_ref().map(|l| ix.span_at(l.line, l.column, 1)))
}

const NOTE: &str = "an `edit` parameter is the caller's variable (SPEC-OWN-004): a function value carries it only where its type says `edit` (`fn(edit T)`, `|edit v: T|`), and the call through it says `edit` too";

fn function_diagnostic(function: &str, changed: &str, at: Span) -> Diagnostic {
    let what = if changed == "self" {
        "its receiver".to_string()
    } else {
        format!("its parameter `{changed}`")
    };
    let copy = if changed == "self" {
        String::new()
    } else {
        format!(" (`let mut {changed} = {changed}` works on a copy; a value of a function type that says `edit` passes the caller's)")
    };
    let d = Diagnostic::error(CODE, format!("`{function}` changes {what}, so it cannot be used as a value"))
        .at(at.with_label("used as a value here: the change would be lost"))
        .with_help(format!("call `{function}` directly with the caller's variable, or make it return the new value{copy}"));
    d.with_note(NOTE)
}

fn closure_diagnostic(f: &Found, at: Span) -> Diagnostic {
    let name = &f.binding.name;
    let what = match &f.change {
        Change::Assign { .. } => format!("`{name}` is assigned here"),
        Change::Field => format!("a field of `{name}` is assigned here"),
        Change::Element => format!("an element of `{name}` is assigned here"),
        Change::Method(m) => format!("`{m}` changes `{name}` here"),
        Change::Argument(c) => format!("`{c}` changes `{name}` here"),
        Change::LendMut => format!("`{name}` is lent for change here"),
    };
    let direct = match &f.change {
        Change::Argument(c) => format!("call `{c}` directly with the caller's variable"),
        Change::Method(m) => format!("call `{m}` directly on the caller's variable"),
        _ => "change the caller's variable directly".to_string(),
    };
    let d = Diagnostic::error(CODE, format!("the closure changes its parameter `{name}`, but is used as a value"))
        .at(at.with_label(format!("{what}: the change would be lost")))
        .with_help(format!("{direct}, or make the closure return the new value (`let mut copy = {name}` works on a copy)"));
    d.with_note(NOTE)
}
