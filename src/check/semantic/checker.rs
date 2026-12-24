//! Per-file semantic checks over the AST: undefined values (WJ0001), unknown structs and
//! fields (WJ0005, WJ0009, WJ0014), literal type mismatches (WJ0003) and duplicate top-level
//! definitions (WJ0021). Conservative by construction: every check must be sound on programs
//! that build, which `tests/check_corpus_test.rs` verifies over the repository corpus.

use super::elements::{self, Scope};
use super::index::{is_std_name, FileNames, Index};
use super::iterators;
use super::mismatch::check_literal;
use super::rules::{self, Kind};
use super::visit::{walk_block, walk_expr, walk_pattern, walk_stmt, Visitor};

mod iter_use;
mod numeric_flow;
use iter_use::Use;
use numeric_flow::Callee;
use crate::check::locate::Locator;
use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, SourceIndex, Span};
use crate::fuzzy_matcher::levenshtein_distance;
use crate::parser::{Expression, Item, Literal, Parameter, Pattern, SourceLocation, Statement, Type};
use std::collections::{HashMap, HashSet};

pub struct FileInput<'a> {
    pub file: &'a str,
    pub text: &'a str,
    pub items: &'a [Item<'static>],
}

pub fn check_file(idx: &Index, input: &FileInput<'_>, out: &mut Vec<Diagnostic>) {
    let six = SourceIndex::new(input.file, input.text);
    let names = FileNames::collect(input.items);
    let mut cx = Cx {
        idx,
        names: &names,
        loc: Locator::new(&six),
        out,
        aliases: crate::check::std_calls::std_imports(input.items),
    };
    cx.items(input.items, true);
}

struct Cx<'a, 'o> {
    idx: &'a Index,
    names: &'a FileNames,
    loc: Locator<'a>,
    out: &'o mut Vec<Diagnostic>,
    /// `use std::strings` -> `strings`: the std modules this file imports, by the name it uses.
    aliases: HashMap<String, String>,
}

/// Methods every value has, whatever its type declares.
const UNIVERSAL: &[&str] = &["clone", "to_string", "eq", "ne", "into", "try_into", "to_owned", "borrow", "borrow_mut", "as_ref", "hash", "fmt"];

fn type_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Custom(n) | Type::Generic(n) => Some(n.as_str()),
        Type::Reference(t) | Type::MutableReference(t) => type_name(t),
        _ => None,
    }
}

/// Type parameter -> bounds, from `<T: A + B>` lists and `where T: C` clauses.
fn generic_bounds(params: &[&Vec<crate::parser::TypeParam>], wheres: &[&Vec<(String, Vec<String>)>]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for tp in params.iter().flat_map(|p| p.iter()) {
        out.entry(tp.name.clone()).or_default().extend(tp.bounds.iter().cloned());
    }
    for (n, bs) in wheres.iter().flat_map(|w| w.iter()) {
        if let Some(e) = out.get_mut(n) {
            e.extend(bs.iter().cloned());
        }
    }
    out
}

impl Cx<'_, '_> {
    fn items(&mut self, items: &[Item<'static>], top_level: bool) {
        let mut seen_values: HashMap<String, usize> = HashMap::new();
        let mut seen_types: HashMap<String, usize> = HashMap::new();
        for item in items {
            match item {
                Item::Function { decl, .. } => {
                    if top_level {
                        self.duplicate("fn", &decl.name, &mut seen_values);
                    }
                    let generics = generic_bounds(&[&decl.type_params], &[&decl.where_clause]);
                    self.body(&decl.parameters, &decl.body, None, decl.return_type.as_ref(), generics);
                }
                Item::Impl { block, .. } => {
                    if let Some((tr, missing)) = rules::missing_trait_items(self.idx, block) {
                        let list = missing.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ");
                        let mut d = Diagnostic::error("WJ0018", format!("not all trait items implemented, missing: {list}"));
                        if let Some(sp) = self.loc.top_level_decl("impl", &tr, 0) {
                            d = d.at(sp.with_label(format!("missing {list}")));
                        }
                        self.out.push(d.with_help(format!("define {list} in this `impl {tr}` block")));
                    }
                    let self_ty = block.type_name.split('<').next().unwrap_or("").to_string();
                    for f in &block.functions {
                        let generics = generic_bounds(&[&block.type_params, &f.type_params], &[&block.where_clause, &f.where_clause]);
                        self.body(&f.parameters, &f.body, Some(&self_ty), f.return_type.as_ref(), generics);
                    }
                }
                Item::Trait { decl, .. } => {
                    if top_level {
                        self.duplicate("trait", &decl.name, &mut seen_types);
                    }
                    for m in &decl.methods {
                        if let Some(body) = &m.body {
                            self.body(&m.parameters, body, None, m.return_type.as_ref(), HashMap::new());
                        }
                    }
                }
                Item::Struct { decl, .. } => {
                    if top_level {
                        self.duplicate("struct", &decl.name, &mut seen_types);
                    }
                }
                Item::Enum { decl, .. } => {
                    if top_level {
                        self.duplicate("enum", &decl.name, &mut seen_types);
                    }
                }
                Item::Const { name, value, .. } | Item::Static { name, value, .. } => {
                    if top_level {
                        let kw = if matches!(item, Item::Const { .. }) { "const" } else { "static" };
                        self.duplicate(kw, name, &mut seen_values);
                    }
                    self.free_expr(value);
                }
                Item::Mod { items, .. } => self.items(items, false),
                _ => {}
            }
        }
    }

    fn duplicate(&mut self, kw: &str, name: &str, seen: &mut HashMap<String, usize>) {
        let n = seen.entry(name.to_string()).or_insert(0);
        let nth = *n;
        *n += 1;
        if nth == 0 {
            return;
        }
        let mut d = Diagnostic::error(
            "WJ0021",
            format!("the name `{name}` is defined more than once in this module"),
        );
        if let Some(sp) = self.loc.top_level_decl(kw, name, nth) {
            d = d.at(sp.with_label("redefined here"));
        }
        if let Some(first) = self.loc.top_level_decl(kw, name, 0) {
            d = d.with_secondary(first.with_label("first defined here"));
        }
        self.out.push(d.with_help("rename one of them or delete the duplicate"));
    }

    fn free_expr(&mut self, e: &Expression<'_>) {
        let empty = HashSet::new();
        let mut ck = Checker::new(self, &empty, HashMap::new(), None);
        walk_expr(&mut ck, e);
    }

    fn body(
        &mut self,
        params: &[Parameter<'_>],
        body: &[&Statement<'_>],
        self_ty: Option<&str>,
        ret: Option<&Type>,
        generics: HashMap<String, Vec<String>>,
    ) {
        let mut col = Collect::new(self.idx, &self.aliases, self.idx.declared.as_ref());
        let mut typed: HashMap<String, String> = HashMap::new();
        for p in params {
            col.bind(&p.name);
            if let Some(pat) = &p.pattern {
                walk_pattern(&mut col, pat);
            }
            if let Some(t) = type_name(&p.type_) {
                typed.insert(p.name.clone(), t.to_string());
            }
            if let Some(t) = col.user_element(&p.type_) {
                col.seq_elems.insert(p.name.clone(), t);
            }
            if let Some(k) = rules::type_kind(&p.type_) {
                col.scalars.insert(p.name.clone(), (k, true));
            }
            if let Some(t) = crate::ir::stdlib_tables::surface_type_name(&p.type_) {
                col.surface_of.insert(p.name.clone(), t);
            }
            if type_name(&p.type_)
                .is_some_and(|t| col.names_json(t))
            {
                col.json_locals.insert(p.name.clone());
            }
        }
        walk_block(&mut col, body);
        let Collect {
            names,
            counts,
            mut let_types,
            scalars,
            iter_locals,
            surface_of,
            uses,
            elems,
            closure_args,
            json_locals,
            ..
        } = col;
        let json_locals: HashSet<String> = json_locals
            .into_iter()
            .filter(|n| counts.get(n).copied().unwrap_or(0) == 1)
            .collect();
        // an untyped closure parameter has the type its calls give it (`let f = |a, b| ..` then `f(V { .. }, w)`)
        for (n, t) in closure_args.into_iter().filter_map(|(n, t)| Some((n, t?))) {
            let_types.entry(n).or_insert(t);
        }
        let mut list_elems: HashMap<String, Kind> = elems
            .into_iter()
            .filter(|(n, k)| matches!(k, Kind::Int | Kind::Float) && counts.get(n).copied().unwrap_or(0) == 1)
            .collect();
        for p in params {
            let kind = elements::element_of_type(&p.type_).filter(|k| matches!(k, Kind::Int | Kind::Float));
            if let (Some(k), 1) = (kind, counts.get(&p.name).copied().unwrap_or(0)) {
                list_elems.insert(p.name.clone(), k);
            }
        }
        let surface_of: HashMap<String, &'static str> = surface_of.into_iter().filter(|(n, _)| counts.get(n).copied().unwrap_or(0) == 1).collect();
        let iter_locals: iterators::IterLocals = iter_locals.into_iter().filter(|(n, _)| counts.get(n).copied().unwrap_or(0) == 1).collect();
        let scalars: HashMap<String, (Kind, bool)> = scalars
            .into_iter()
            .filter(|(n, _)| counts.get(n).copied().unwrap_or(0) == 1)
            .collect();
        typed.retain(|n, _| counts.get(n).copied().unwrap_or(0) <= 1);
        for (n, t) in let_types {
            if counts.get(&n).copied().unwrap_or(0) == 1 {
                typed.insert(n, t);
            }
        }
        let mut ck = Checker::new(self, &names, typed, self_ty.map(str::to_string));
        ck.generics = generics;
        ck.ret_ty = ret.cloned();
        ck.scalars = scalars;
        ck.list_elems = list_elems;
        ck.iter_locals = iter_locals;
        ck.surface_of = surface_of;
        ck.json_locals = json_locals;
        ck.name_uses = uses;
        walk_block(&mut ck, body);
        for (name, location) in iter_use::reuse_after_consumption(body, &ck.iter_locals) {
            let at = Expression::Identifier { name, location: location.clone() };
            ck.iterator_as_list(&at, Use::Twice, &location);
        }
        if let Some(Statement::Expression { expr, location }) = body.last().map(|s| &**s) {
            ck.returned_iterator(expr, location);
        }
        if let (Some(Statement::Expression { expr, .. }), Some(ty)) = (body.last().map(|s| &**s), ret) {
            ck.wrapper_mismatch(ty, expr, " in return value");
            ck.numeric_into_type(ty, expr, " in return value");
        }
        // A literal tail expression is the return value too.
        if let (Some(Statement::Expression { expr: Expression::Literal { value, location }, .. }), Some(ty)) =
            (body.last().map(|s| &**s), ret)
        {
            let span = ck.cx.loc.literal(location, value);
            if let Some(d) = check_literal(value, ty, ck.cx.idx, span, " in return value") {
                ck.cx.out.push(d);
            }
        }
        super::arms::check(params, body, ret.is_none(), &ck.cx.loc, ck.cx.out);
    }
}

/// First pass over a function: every name bound anywhere in it, how often, and the struct type
/// of `let x = Point { .. }` / `let x: Point` bindings.
struct Collect<'i> {
    idx: &'i Index,
    aliases: &'i HashMap<String, String>,
    declared: Option<&'i super::declared::Declared>,
    /// Bindings that hold a sequence of one scalar kind (`let cs = strings.chars(s)`), from declarations.
    elems: HashMap<String, Kind>,
    names: HashSet<String>,
    counts: HashMap<String, usize>,
    let_types: HashMap<String, String>,
    /// Bindings that hold a list of one user struct or enum (`vs: Vec<V>`, `let vs = [V { .. }]`), by declaration.
    seq_elems: HashMap<String, String>,
    /// Untyped parameters of closures bound with `let f = |a, b| ..`: closure name -> parameter names.
    closures: HashMap<String, Vec<Option<String>>>,
    /// Untyped closure parameter -> the user type every call passes for it (`None` once two calls disagree).
    closure_args: HashMap<String, Option<String>>,
    /// `let x: int = ..` / `let s = "lit"`: scalar kind and whether it was declared.
    scalars: HashMap<String, (Kind, bool)>,
    /// Bindings initialized with a std iterator (`let parts = "a,b".split(",")`), by the std declaration.
    iter_locals: iterators::IterLocals,
    /// Bindings declared with a std surface type (`let m: HashMap<string, int>`, a `&Vec<int>` parameter).
    surface_of: HashMap<String, &'static str>,
    /// Bindings holding a `json::Value`, by declaration (an annotation, or a `json::` function's result).
    json_locals: HashSet<String>,
    uses: HashMap<String, usize>,
}

impl<'i> Collect<'i> {
    fn new(idx: &'i Index, aliases: &'i HashMap<String, String>, declared: Option<&'i super::declared::Declared>) -> Self {
        Self {
            idx,
            declared,
            aliases,
            elems: HashMap::new(),
            names: HashSet::new(),
            counts: HashMap::new(),
            let_types: HashMap::new(),
            seq_elems: HashMap::new(),
            closures: HashMap::new(),
            closure_args: HashMap::new(),
            scalars: HashMap::new(),
            iter_locals: HashMap::new(),
            surface_of: HashMap::new(),
            json_locals: HashSet::new(),
            uses: HashMap::new(),
        }
    }

    /// Whether an annotation names the json value type (and not a project type of the same name).
    fn names_json(&self, t: &str) -> bool {
        crate::stdlib_surface::json_receivers::is_json_type(t) && !self.idx.structs.contains_key(t) && !self.idx.enums.contains(t)
    }

    /// Whether `e` is a `json::Value` by declaration: `json::object()`, or `json::parse(..)?` / `.unwrap()` of a
    /// function that wraps one.
    fn is_json_value(&self, e: &Expression<'_>) -> bool {
        use crate::stdlib_surface::json_receivers as j;
        let call_of = |e: &Expression<'_>| match e {
            Expression::Call { function, .. } => match &**function {
                Expression::Identifier { name, .. } => j::json_fn(name).map(str::to_string),
                _ => None,
            },
            _ => None,
        };
        match e {
            Expression::TryOp { expr, .. } => {
                call_of(expr).is_some_and(|f| j::WRAPPED_PRODUCERS.contains(&f.as_str()))
            }
            Expression::MethodCall { object, method, .. }
                if matches!(method.as_str(), "unwrap" | "expect") =>
            {
                call_of(object).is_some_and(|f| j::WRAPPED_PRODUCERS.contains(&f.as_str()))
            }
            other => call_of(other).is_some_and(|f| j::VALUE_PRODUCERS.contains(&f.as_str())),
        }
    }

    /// Scalar kind of a call to a unique, non-generic project function with a scalar return type.
    fn call_kind(&self, e: &Expression<'_>) -> Option<Kind> {
        let Expression::Call { function, .. } = e else { return None };
        let Expression::Identifier { name, .. } = &**function else { return None };
        let Some([info]) = self.idx.fns.get(name).map(Vec::as_slice) else { return None };
        if info.generic {
            return None;
        }
        info.ret.as_ref().and_then(rules::type_kind)
    }

    fn bind(&mut self, n: &str) {
        self.names.insert(n.to_string());
        *self.counts.entry(n.to_string()).or_default() += 1;
    }

    /// A project struct or enum named by a type (`V`, `&V`).
    fn user_type(&self, t: &Type) -> Option<String> {
        let n = type_name(t)?;
        (self.idx.structs.contains_key(n) || self.idx.enums.contains(n)).then(|| n.to_string())
    }

    /// The project struct or enum a list type holds (`Vec<V>`, `[V; 3]`, `&Vec<V>`).
    fn user_element(&self, t: &Type) -> Option<String> {
        match t {
            Type::Vec(e) | Type::Array(e, _) => self.user_type(e),
            Type::Parameterized(n, args) if n == "Vec" && args.len() == 1 => self.user_type(&args[0]),
            Type::Reference(i) | Type::MutableReference(i) => self.user_element(i),
            _ => None,
        }
    }

    /// The project type of an expression, when its declaration says so: a struct literal or a typed local.
    fn expr_user_type(&self, e: &Expression<'_>) -> Option<String> {
        match e {
            Expression::StructLiteral { name, .. } if !name.contains("::") && self.idx.structs.contains_key(name) => Some(name.clone()),
            // `E::A` / `E::B(1)` of a project enum
            Expression::Identifier { name, .. } if name.contains("::") => self.enum_of_path(name),
            Expression::Call { function, .. } => match &**function {
                Expression::Identifier { name, .. } if name.contains("::") => self.enum_of_path(name),
                _ => None,
            },
            Expression::Identifier { name, .. } => self.let_types.get(name).cloned(),
            _ => None,
        }
    }

    /// The project enum a variant path `E::A` names: exactly two segments, the first a declared enum and the second one
    /// of its declared variants (`E::parse(..)` is a function, whose result the declaration does not say).
    fn enum_of_path(&self, path: &str) -> Option<String> {
        let (e, v) = path.split_once("::")?;
        let declared = self.idx.variants.get(e).is_some_and(|vs| vs.iter().any(|x| x == v));
        (declared && self.idx.enums.contains(e)).then(|| e.to_string())
    }

    /// The element type of a list expression: a list-typed binding, or `&list` / `list.iter()` of one.
    fn list_element(&self, e: &Expression<'_>) -> Option<String> {
        match e {
            Expression::Identifier { name, .. } => self.seq_elems.get(name).cloned(),
            Expression::Unary { operand, .. } => self.list_element(operand),
            _ => None,
        }
    }
}

impl Visitor for Collect<'_> {
    fn expr(&mut self, e: &Expression<'_>) {
        if let Expression::Identifier { name, .. } = e {
            *self.uses.entry(name.clone()).or_default() += 1;
        }
        // `f(V { .. }, w)` of a closure `let f = |a, b| ..`: its untyped parameters take the arguments' types
        if let Expression::Call { function, arguments, .. } = e {
            if let Expression::Identifier { name, .. } = &**function {
                if let Some(params) = self.closures.get(name).cloned() {
                    for (p, (_, a)) in params.iter().zip(arguments.iter()) {
                        let (Some(p), Some(t)) = (p, self.expr_user_type(a)) else { continue };
                        let slot = self.closure_args.entry(p.clone()).or_insert_with(|| Some(t.clone()));
                        if slot.as_deref() != Some(t.as_str()) {
                            *slot = None;
                        }
                    }
                }
            }
        }
    }
    fn pattern(&mut self, p: &Pattern<'_>) {
        match p {
            Pattern::Identifier(n) | Pattern::Ref(n) | Pattern::RefMut(n) | Pattern::MutBinding(n) => {
                self.bind(n)
            }
            Pattern::EnumVariant(_, crate::parser::EnumPatternBinding::Single(n)) => self.bind(n),
            _ => {}
        }
    }
    fn closure(&mut self, params: &[String]) {
        // `|a: V|`: the parameter has its declared type
        for p in params {
            if let Some((n, t)) = p.split_once(':') {
                let t = t.trim().trim_start_matches('&').trim();
                let t = t.strip_prefix("mut ").unwrap_or(t).trim();
                if self.idx.structs.contains_key(t) || self.idx.enums.contains(t) {
                    self.let_types.insert(n.trim().to_string(), t.to_string());
                }
            }
        }
        // A parameter may be a pattern such as `(k, v)`: bind every identifier in it.
        for p in params {
            p.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()))
                .for_each(|w| self.bind(w));
        }
    }
    fn stmt(&mut self, s: &Statement<'_>) {
        // `for v in vs` over a list of a project type: the binding has that type
        if let Statement::For { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), iterable, .. } = s {
            if let Some(t) = self.list_element(iterable) {
                self.let_types.insert(n.clone(), t);
            }
        }
        if let Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_, value, .. } = s {
            let elem = match (type_, value) {
                (Some(t), _) => self.user_element(t),
                (None, Expression::Array { elements, .. }) => elements.first().and_then(|e| self.expr_user_type(e)),
                _ => None,
            };
            match elem {
                Some(t) => self.seq_elems.insert(n.clone(), t),
                None => self.seq_elems.remove(n),
            };
            if let Expression::Closure { parameters, .. } = value {
                let untyped = parameters.iter().map(|p| (!p.contains([':', '(', '&'])).then(|| p.trim().to_string())).collect();
                self.closures.insert(n.clone(), untyped);
            }
        }
        // `for ch in strings.chars(text)`: the binding has the declared element kind.
        if let Statement::For { pattern: Pattern::Identifier(n), iterable, .. } = s {
            let found = self.declared.and_then(|declared| {
                let scope = Scope { scalars: &self.scalars, elems: &self.elems, aliases: self.aliases, names: &self.names, declared };
                elements::iterable_element(&scope, iterable)
            });
            if let Some(k) = found {
                self.scalars.insert(n.clone(), (k, true));
            }
        }
        // `match get(..) { Ok(u) => .., }`: `u` is the struct inside the Result / Option
        if let Statement::Match { value, arms, .. } = s {
            if let Some(st) = wrapped_struct(self.idx, value) {
                for arm in arms {
                    if let Pattern::EnumVariant(v, crate::parser::EnumPatternBinding::Single(n)) = &arm.pattern {
                        if matches!(v.as_str(), "Ok" | "Some") {
                            self.let_types.insert(n.clone(), st.clone());
                        }
                    }
                }
            }
        }
        if let Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_: Some(t), .. } = s {
            if let Some(st) = crate::ir::stdlib_tables::surface_type_name(t) {
                self.surface_of.insert(n.clone(), st);
            }
        }
        if let Statement::Let {
            pattern: Pattern::Identifier(n) | Pattern::MutBinding(n),
            type_,
            value,
            ..
        } = s
        {
            let annotated = type_
                .as_ref()
                .and_then(type_name)
                .is_some_and(|t| self.names_json(t));
            if annotated || (type_.is_none() && self.is_json_value(value)) {
                self.json_locals.insert(n.clone());
            }
        }
        if let Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_: None, value, .. } = s {
            let recv = |e: &Expression<'_>| iterators::receiver_type(e, &self.surface_of).or_else(|| matches!(e, Expression::Identifier { name, .. } if self.scalars.get(name).is_some_and(|k| k.0 == Kind::Str)).then_some("String"));
            if let Some(root) = iterators::iterator_root(value, &recv, &self.iter_locals) {
                self.iter_locals.insert(n.clone(), root);
            }
        }
        if let Statement::Let {
            pattern: Pattern::Identifier(n) | Pattern::MutBinding(n),
            type_,
            value,
            ..
        } = s
        {
            let ty = type_.as_ref().and_then(type_name).map(str::to_string).or_else(|| match value {
                Expression::StructLiteral { name, .. } if !name.contains("::") => Some(name.clone()),
                // `let u = get(..)?` / `.unwrap()` / `.expect(..)` / `.unwrap_or(..)`
                Expression::TryOp { expr, .. } => wrapped_struct(self.idx, expr),
                Expression::MethodCall { object, method, .. } if matches!(method.as_str(), "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default") => wrapped_struct(self.idx, object),
                // `let x = vs[i]` of a list of a project type
                Expression::Index { object, index, .. } if !matches!(index, Expression::Range { .. }) => self.list_element(object),
                // `let a = Level::Low` / `Level::Num(1)`: a variant of a declared enum is that enum
                Expression::Identifier { name, .. } if name.contains("::") => self.enum_of_path(name),
                Expression::Call { function, .. } => match &**function {
                    Expression::Identifier { name, .. } if name.contains("::") => self.enum_of_path(name),
                    _ => None,
                },
                _ => None,
            });
            if let Some(t) = ty {
                self.let_types.insert(n.clone(), t);
            }
            let declared = match type_ {
                Some(t) => rules::type_kind(t).map(|k| (k, true)),
                None => match value {
                    Expression::Literal { value: lit, .. } => rules::literal_kind(lit).map(|k| (k, false)),
                    other => self.call_kind(other).map(|k| (k, true)),
                },
            };
            if let Some(k) = declared {
                self.scalars.insert(n.clone(), k);
            }
            let elem = match (type_, self.declared) {
                (Some(t), _) => elements::element_of_type(t),
                (None, Some(declared)) => {
                    let scope = Scope { scalars: &self.scalars, elems: &self.elems, aliases: self.aliases, names: &self.names, declared };
                    elements::iterable_element(&scope, value)
                }
                (None, None) => None,
            };
            match elem {
                Some(k) => self.elems.insert(n.clone(), k),
                None => self.elems.remove(n),
            };
        }
    }
}

/// The user struct inside the `Result`/`Option` a plain call of a project function returns (`fn get(..) -> Result<User, string>`).
fn wrapped_struct(idx: &Index, e: &Expression<'_>) -> Option<String> {
    let Expression::Call { function, .. } = e else { return None };
    let Expression::Identifier { name, .. } = &**function else { return None };
    if name.contains("::") {
        return None;
    }
    let Some([info]) = idx.fns.get(name).map(Vec::as_slice) else { return None };
    if info.generic {
        return None;
    }
    let inner = match info.ret.as_ref()? {
        Type::Result(t, _) => &**t,
        Type::Option(t) => &**t,
        _ => return None,
    };
    let Type::Custom(s) = inner else { return None };
    match idx.structs.get(s).map(Vec::as_slice) {
        Some([si]) if !si.generic => Some(s.clone()),
        _ => None,
    }
}


struct Checker<'c, 'a, 'o> {
    cx: &'c mut Cx<'a, 'o>,
    locals: &'c HashSet<String>,
    typed: HashMap<String, String>,
    self_ty: Option<String>,
    ret_ty: Option<Type>,
    scalars: HashMap<String, (Kind, bool)>,
    /// Bindings declared as a list of one numeric kind (`xs: Vec<int>`), by declaration.
    list_elems: HashMap<String, Kind>,
    iter_locals: iterators::IterLocals,
    surface_of: HashMap<String, &'static str>,
    /// Bindings that hold a `json::Value` (see `Collect::json_locals`).
    json_locals: HashSet<String>,
    /// How often each name is mentioned in the function (an iterator mentioned once may take `.count()`/`.next()`).
    name_uses: HashMap<String, usize>,
    /// Iterator bindings whose `.collect()` fix was already offered by an earlier report.
    collected: HashSet<String>,
    skip: HashSet<usize>,
    macro_locs: Vec<SourceLocation>,
    /// The function's type parameters and their bounds (impl and method `<T: ..>` and `where` clauses).
    generics: HashMap<String, Vec<String>>,
}

impl<'c, 'a, 'o> Checker<'c, 'a, 'o> {
    fn new(
        cx: &'c mut Cx<'a, 'o>,
        locals: &'c HashSet<String>,
        typed: HashMap<String, String>,
        self_ty: Option<String>,
    ) -> Self {
        Self {
            cx,
            locals,
            typed,
            self_ty,
            ret_ty: None,
            scalars: HashMap::new(),
            list_elems: HashMap::new(),
            iter_locals: HashMap::new(),
            surface_of: HashMap::new(),
            json_locals: HashSet::new(),
            name_uses: HashMap::new(),
            collected: HashSet::new(),
            skip: HashSet::new(),
            macro_locs: Vec::new(),
            generics: HashMap::new(),
        }
    }

    /// Location to search from: identifiers inside `${..}` carry the sub-parser's own
    /// coordinates, so they are located relative to the enclosing macro instead.
    fn effective(&self, loc: &SourceLocation) -> SourceLocation {
        match (loc, self.macro_locs.last()) {
            (Some(l), Some(m)) if l.file.as_os_str().is_empty() => m.clone(),
            _ => loc.clone(),
        }
    }

    fn defined(&self, name: &str) -> bool {
        name.is_empty()
            || name.starts_with(|c: char| c.is_uppercase() || c == '_')
            || name.contains("::")
            || self.locals.contains(name)
            || self.cx.names.has_value(name)
            || self.cx.names.glob
            || is_std_name(name)
            || self.cx.idx.fns.contains_key(name)
    }

    fn identifier(&mut self, name: &str, loc: &SourceLocation) {
        if self.defined(name) {
            return;
        }
        let eff = self.effective(loc);
        let mut span = self.cx.loc.word(&eff, name);
        if span.is_none() && !self.macro_locs.is_empty() {
            span = self.cx.loc.first_use(name);
        }
        let mut d = Diagnostic::error("WJ0001", format!("cannot find value `{name}` in this scope"));
        if let Some(sp) = &span {
            d = d.at(sp.clone().with_label("not found in this scope"));
        }
        let candidates = self
            .locals
            .iter()
            .chain(self.cx.names.values.iter())
            .chain(self.cx.names.imported.iter());
        match closest(name, candidates) {
            Some(best) => {
                d = d.with_help(format!("a value with a similar name exists: `{best}`"));
                if let Some(sp) = span {
                    d = d.with_fix(replace_fix(&sp, &best, format!("replace `{name}` with `{best}`")));
                }
            }
            None => {
                d = d.with_help(format!(
                    "declare it before use, for example `let {name} = ...`, or check the spelling"
                ));
            }
        }
        self.cx.out.push(d);
    }

    fn known_struct_fields(&self, ty: &str) -> Option<&'a [(String, Type)]> {
        let idx: &'a Index = self.cx.idx;
        match idx.structs.get(ty).map(Vec::as_slice) {
            Some([one]) if !one.generic && !one.is_tuple => Some(one.fields.as_slice()),
            _ => None,
        }
    }

    fn struct_literal(&mut self, name: &str, fields: &[(String, &Expression<'_>)], loc: &SourceLocation) {
        if name.contains("::") || name == "Self" {
            return;
        }
        let idx: &'a Index = self.cx.idx;
        let Some(infos) = idx.structs.get(name) else {
            self.unknown_struct(name, loc);
            return;
        };
        let Some(decl_fields) = self.known_struct_fields(name) else {
            let _ = infos;
            return;
        };
        let declared: Vec<&str> = decl_fields.iter().map(|(n, _)| n.as_str()).collect();
        let mut unknown = false;
        for (fname, value) in fields {
            if declared.contains(&fname.as_str()) {
                // `Some(lit)` for an `Option<T>` field: the literal is checked against `T`
                if let (Expression::Call { function, arguments, .. }, Some((_, Type::Option(inner)))) = (value, decl_fields.iter().find(|(n, _)| n == fname)) {
                    if let (Expression::Identifier { name: ctor, .. }, [(None, Expression::Literal { value: lit, location })]) = (&**function, arguments.as_slice()) {
                        if ctor == "Some" {
                            let span = self.cx.loc.literal(location, lit);
                            let ctx = format!(" in field `{fname}` of `{name}`");
                            if let Some(d) = check_literal(lit, inner, self.cx.idx, span, &ctx) {
                                self.cx.out.push(d);
                            }
                        }
                    }
                }
                if let (Expression::Literal { value: lit, location }, Some((_, ty))) =
                    (value, decl_fields.iter().find(|(n, _)| n == fname))
                {
                    let span = self.cx.loc.literal(location, lit);
                    let ctx = format!(" in field `{fname}` of `{name}`");
                    if let Some(d) = check_literal(lit, ty, self.cx.idx, span, &ctx) {
                        self.cx.out.push(d);
                    }
                }
                continue;
            }
            unknown = true;
            let span = self.cx.loc.word(loc, fname);
            let mut d = Diagnostic::error(
                "WJ0014",
                format!("struct `{name}` has no field named `{fname}`"),
            );
            if let Some(sp) = &span {
                d = d.at(sp.clone().with_label("unknown field"));
            }
            d = d.with_help(format!("`{name}` has the fields: {}", declared.join(", ")));
            // Only fields not already given may be suggested: renaming onto a given field would
            // trade this error for a duplicate (gate: applying a fix never adds a diagnostic).
            let unused: Vec<String> = declared.iter().filter(|d| !fields.iter().any(|(n, _)| n == *d)).map(|s| s.to_string()).collect();
            if let (Some(best), Some(sp)) = (closest(fname, unused.iter()), span) {
                d = d.with_fix(replace_fix(&sp, &best, format!("rename the field to `{best}`")));
            }
            self.cx.out.push(d);
        }
        if unknown {
            return;
        }
        let given: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
        let missing: Vec<&str> = declared.iter().copied().filter(|d| !given.contains(d)).collect();
        if !missing.is_empty() {
            let list = missing.iter().map(|m| format!("`{m}`")).collect::<Vec<_>>().join(", ");
            let mut d = Diagnostic::error(
                "WJ0009",
                format!("missing field{} {list} in initializer of `{name}`", if missing.len() > 1 { "s" } else { "" }),
            );
            if let Some(sp) = self.cx.loc.word(loc, name) {
                d = d.at(sp.with_label(format!("missing {list}")));
            }
            self.cx.out.push(d.with_help(format!("add the missing field{}", if missing.len() > 1 { "s" } else { "" })));
        }
    }

    fn unknown_struct(&mut self, name: &str, loc: &SourceLocation) {
        let known = self.cx.idx.types.contains(name)
            || self.cx.names.has_value(name)
            || self.cx.names.glob
            || is_std_name(name)
            || crate::type_classification::is_known_copy_aggregate(name);
        if known || PRELUDE_TYPES.contains(&name) {
            return;
        }
        let mut d = Diagnostic::error("WJ0005", format!("cannot find struct `{name}` in this scope"));
        if let Some(sp) = self.cx.loc.word(loc, name) {
            d = d.at(sp.with_label("not found in this scope"));
        }
        let structs: Vec<String> = self.cx.idx.structs.keys().cloned().collect();
        match closest(name, structs.iter()) {
            Some(best) => d = d.with_help(format!("a struct with a similar name exists: `{best}`")),
            None => d = d.with_help(format!("define it with `struct {name} {{ .. }}` or import it with `use`")),
        }
        self.cx.out.push(d);
    }

    fn field_access(&mut self, object: &Expression<'_>, field: &str, loc: &SourceLocation) {
        let Expression::Identifier { name, .. } = object else { return };
        let ty = if name == "self" {
            self.self_ty.clone()
        } else {
            self.typed.get(name).cloned()
        };
        let Some(ty) = ty else { return };
        if field.chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        let Some(decl_fields) = self.known_struct_fields(&ty) else { return };
        if decl_fields.iter().any(|(n, _)| n == field) {
            return;
        }
        let declared: Vec<String> = decl_fields.iter().map(|(n, _)| n.clone()).collect();
        let mut span = self.cx.loc.word(loc, field);
        if span.is_none() && !self.macro_locs.is_empty() {
            span = self.cx.loc.first_use(field);
        }
        let mut d = Diagnostic::error("WJ0014", format!("no field `{field}` on type `{ty}`"));
        if let Some(sp) = &span {
            d = d.at(sp.clone().with_label("unknown field"));
        }
        d = d.with_help(format!("`{ty}` has the fields: {}", declared.join(", ")));
        if let (Some(best), Some(sp)) = (closest(field, declared.iter()), span) {
            d = d.with_fix(replace_fix(&sp, &best, format!("rename the field to `{best}`")));
        }
        self.cx.out.push(d);
    }

    /// Insert `.collect()` at the end of the `let [mut] <name>[: T] = <iterator>` line when that line is exactly that
    /// statement (one binding of the name, no trailing comment, the initializer ends in `)`).
    /// Byte range of the line `let [mut] <name>[: T] = ..` when the function binds the name exactly once on a line of
    /// its own.
    fn binding_line(&self, name: &str) -> Option<(usize, usize)> {
        let text = self.cx.loc.ix.text();
        let mut found: Option<(usize, usize)> = None;
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            let t = line.trim_start();
            let rest = t.strip_prefix("let mut ").or_else(|| t.strip_prefix("let "));
            if let Some(rest) = rest.and_then(|r| r.strip_prefix(name)) {
                if rest.starts_with([' ', ':']) {
                    if found.is_some() {
                        return None; // two bindings of the name
                    }
                    found = Some((offset, offset + line.trim_end().len()));
                }
            }
            offset += line.len();
        }
        found
    }

    /// The edit that makes `let <name> = ..` `let mut <name> = ..` (`Some(None)` when it already is): `.next()` takes
    /// `&mut self` (ADR-0002), so the `.first()` fix of an iterator binding must declare it.
    pub(super) fn binding_mut_edit(&self, name: &str) -> Option<Option<Edit>> {
        let (start, _) = self.binding_line(name)?;
        let text = self.cx.loc.ix.text();
        let line = &text[start..];
        let indent = line.len() - line.trim_start().len();
        if line.trim_start().starts_with("let mut ") {
            return Some(None);
        }
        let at = start + indent + "let ".len();
        let sp = self.cx.loc.ix.span(at, at);
        Some(Some(Edit { span: sp, replacement: "mut ".to_string() }))
    }

    fn collect_fix_for_binding(&self, name: &str) -> Option<Fix> {
        let text = self.cx.loc.ix.text();
        let found = self.binding_line(name);
        let (start, end) = found?;
        let stmt = &text[start..end];
        if !stmt.contains(" = ") || stmt.contains("//") || stmt.trim_end().ends_with(".collect()") || !stmt.trim_end().ends_with(')') {
            return None;
        }
        let sp = self.cx.loc.ix.span(end, end);
        let mut fix = replace_fix(&sp, ".collect()", "call `.collect()` to make the iterator a list".to_string());
        fix.applicability = Applicability::MachineApplicable;
        Some(fix)
    }

    /// `v.m()` on a `json::Value`, which has no methods but `clone`: the operation is a `json::` function (WJ0015).
    fn json_method_missing(&mut self, name: &str, method: &str, loc: &SourceLocation) {
        let mut d = Diagnostic::error(
            "WJ0015",
            format!("no method `{method}` found for `json::Value`"),
        );
        if let Some(sp) = self
            .cx
            .loc
            .word(loc, method)
            .or_else(|| self.cx.loc.first_use(method))
        {
            d = d.at(sp.with_label("method not found"));
        }
        self.cx.out.push(d.with_help(format!(
            "a `json::Value` has no methods: call the function, `json::{method}({name}, ..)`"
        )));
    }

    /// `x.m()` where `x` is known to be a user struct/enum: `m` must exist on it (WJ0015).
    fn method_call(&mut self, object: &Expression<'_>, method: &str, loc: &SourceLocation) {
        self.unknown_anywhere(object, method, loc);
        if let Some(root) = self.iterator_of(object) {
            if iterators::lists_only(method, &root) {
                self.iterator_as_list(object, Use::Method(method), loc);
            }
        }
        let Expression::Identifier { name, .. } = object else {
            return;
        };
        if self.json_locals.contains(name)
            && !crate::stdlib_surface::json_receivers::is_json_value_method(method)
            && !UNIVERSAL.contains(&method)
        {
            self.json_method_missing(name, method, loc);
            return;
        }
        let ty = if name == "self" { self.self_ty.clone() } else { self.typed.get(name).cloned() };
        let Some(ty) = ty else { return };
        if self.int_receiver_lacks(&ty, method, loc) {
            return;
        }
        let idx: &'a Index = self.cx.idx;
        if name != "self" && self.generics.contains_key(&ty) {
            self.generic_method_call(&ty, method, loc);
            return;
        }
        let is_struct = self.known_struct_fields(&ty).is_some();
        let is_enum = idx.enums.contains(&ty) && !idx.types.iter().any(|t| t == &ty && idx.structs.contains_key(t));
        if !(is_struct || is_enum) || idx.opaque_impls.contains(&ty) {
            return;
        }
        let known = idx.methods.get(&ty);
        if known.is_some_and(|m| m.contains(method))
            || idx.blanket_methods.contains(method)
            || UNIVERSAL.contains(&method)
            || self.known_struct_fields(&ty).is_some_and(|f| f.iter().any(|(n, t)| n == method && may_be_callable(t)))
        {
            return;
        }
        let field_named_so = self.known_struct_fields(&ty).is_some_and(|f| f.iter().any(|(n, _)| n == method));
        if !super::std_methods::is_known(method) && !idx.declares_member(method) && !self.cx.names.external {
            return; // already reported as unknown everywhere
        }
        let mut d = Diagnostic::error("WJ0015", format!("no method `{method}` found for `{ty}`"));
        let span = self.cx.loc.word(loc, method).or_else(|| self.cx.loc.first_use(method));
        if let Some(sp) = &span {
            d = d.at(sp.clone().with_label("method not found"));
        }
        let candidates: Vec<String> = known.map(|m| m.iter().cloned().collect()).unwrap_or_default();
        if field_named_so {
            let obj = if let Expression::Identifier { name, .. } = object { name.as_str() } else { "value" };
            d = d.with_help(format!("`{method}` is a field of `{ty}`, not a method: read it as `{obj}.{method}`, without parentheses"));
            self.cx.out.push(d);
            return;
        }
        match (closest(method, candidates.iter()), span) {
            (Some(best), Some(sp)) => {
                d = d.with_help(format!("a method with a similar name exists: `{best}`"));
                d = d.with_fix(replace_fix(&sp, &best, format!("call `{best}` instead")));
            }
            _ => {
                // `min` comes with `Ord`: name the traits that declare the method, so the fix may be a derive
                let traits = idx.traits_declaring(method);
                d = d.with_help(if traits.is_empty() {
                    format!("define it in an `impl {ty}` block")
                } else {
                    let list = traits.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(" or ");
                    format!("define it in an `impl {ty}` block, or give `{ty}` a trait that declares it: {list} (`@derive(..)` or an `impl` block)")
                })
            }
        }
        self.cx.out.push(d);
    }

    /// `x.m()` where `x` is a primitive integer that rustc's std gives no `m` (`u32.checked_abs`): WJ0015, as in a compiled build.
    fn int_receiver_lacks(&mut self, ty: &str, method: &str, loc: &SourceLocation) -> bool {
        let Some(why) = crate::stdlib_surface::int_receivers::missing_on_int(ty, method) else {
            return false;
        };
        let mut d = Diagnostic::error(
            "WJ0015",
            format!("no method `{method}` found for `{ty}`: {why}"),
        );
        if let Some(sp) = self
            .cx
            .loc
            .word(loc, method)
            .or_else(|| self.cx.loc.first_use(method))
        {
            d = d.at(sp.with_label("method not found"));
        }
        self.cx.out.push(d);
        true
    }

    /// `x.m()` where `x: T` is a type parameter: `m` must come from `T`'s bounds (WJ0015), as a compiled generic
    /// function sees only them. A bound this checker does not know (an external trait) leaves the call alone.
    fn generic_method_call(&mut self, ty: &str, method: &str, loc: &SourceLocation) {
        let idx: &'a Index = self.cx.idx;
        let bounds = self.generics.get(ty).cloned().unwrap_or_default();
        let Some(provided) = idx.bound_methods(&bounds) else { return };
        if provided.contains(method) || idx.blanket_methods.contains(method) || UNIVERSAL.contains(&method) || self.cx.names.external {
            return;
        }
        if !super::std_methods::is_known(method) && !idx.declares_member(method) {
            return; // already reported as unknown everywhere
        }
        let mut d = Diagnostic::error("WJ0015", format!("no method `{method}` found for type parameter `{ty}`"));
        if let Some(sp) = self.cx.loc.word(loc, method).or_else(|| self.cx.loc.first_use(method)) {
            d = d.at(sp.with_label("method not found"));
        }
        let traits = idx.traits_declaring(method);
        d = if traits.is_empty() {
            d.with_help(format!("a generic function sees only the methods of `{ty}`'s bounds, and no trait in scope declares `{method}`"))
        } else {
            let list = traits.iter().map(|t| format!("`{ty}: {t}`")).collect::<Vec<_>>().join(" or ");
            d.with_help(format!("a generic function sees only the methods of `{ty}`'s bounds: add a bound that declares `{method}`, such as {list}"))
        };
        self.cx.out.push(d);
    }

    /// `lo(V { .. }, w)` where `fn lo<T: Ord>(a: T, b: T)`: each argument's project type must declare the bounds of
    /// its parameter's type (WJ0017), as the compiled call requires. Only declaration facts are judged
    /// (`Index::satisfies`); an argument of unknown type is left alone.
    fn generic_call_bounds(&mut self, name: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        let idx: &'a Index = self.cx.idx;
        let Some([info]) = idx.fns.get(name).map(Vec::as_slice) else { return };
        if info.has_self || self.locals.contains(name) {
            return;
        }
        for ((_, arg), bounds) in arguments.iter().zip(&info.bounds) {
            let ty = match arg {
                Expression::StructLiteral { name, .. } => Some(name.clone()),
                Expression::Identifier { name, .. } => self.typed.get(name).cloned(),
                _ => None,
            };
            let Some(ty) = ty else { continue };
            let Some(b) = bounds.iter().find(|b| idx.satisfies(&ty, b) == Some(false)) else { continue };
            let tr = b.rsplit("::").next().unwrap_or(b).trim();
            let mut d = Diagnostic::error("WJ0017", format!("trait bound not satisfied: `{ty}: {tr}`"));
            let loc = self.effective(&arg.location());
            if let Some(sp) = self.cx.loc.word(&loc, &ty).or_else(|| self.operand_span(arg)) {
                d = d.at(sp.with_label(format!("`{ty}` does not declare `{tr}`")));
            }
            self.cx.out.push(d.with_help(format!(
                "`{name}` requires `{tr}` here: list it in `{ty}`'s `@derive(..)`, or write an `impl {tr} for {ty}` block"
            )));
            return; // one report per call, as the compiled build gives
        }
    }

    /// A method name that no type in the program, the standard library or the runtime has.
    fn unknown_anywhere(&mut self, object: &Expression<'_>, method: &str, loc: &SourceLocation) {
        if self.cx.names.external || self.cx.names.glob || method.starts_with(|c: char| c.is_uppercase()) {
            return;
        }
        // `json.parse(..)`, `fs.read(..)`: calls on modules and imported names are not methods.
        if let Expression::Identifier { name, .. } = object {
            if name != "self" && !self.locals.contains(name) {
                return;
            }
        }
        if super::std_methods::is_known(method) || self.cx.idx.declares_member(method) {
            return;
        }
        // A type imported from this crate but not in the checked set (a file checked alone) has unseen methods.
        if self.cx.names.crate_types.iter().any(|t| !self.cx.idx.types.contains(t)) {
            return;
        }
        let mut d = Diagnostic::error("WJ0015", format!("no method named `{method}` exists on any type in scope"));
        let span = self.cx.loc.word(loc, method).or_else(|| self.cx.loc.first_use(method));
        if let Some(sp) = &span {
            d = d.at(sp.clone().with_label("unknown method"));
        }
        // `(0..n).reversed()`: the iterator method is `rev` (shared table with `wj fix`)
        let range_rename = crate::stdlib_surface::removed_names::REMOVED_RANGE_METHODS.iter().find(|(old, _)| *old == method);
        if let (Some((_, rev)), Some(sp), Expression::Range { .. }) = (range_rename, &span, object) {
            d = d.with_help(format!("`{method}` does not exist: a range is iterated in reverse with `{rev}`"));
            let mut fix = replace_fix(sp, rev, format!("call `{rev}` instead"));
            fix.applicability = Applicability::MachineApplicable;
            d = d.with_fix(fix);
            d.maturity = Some("heuristic".to_string());
            self.cx.out.push(d);
            return;
        }
        let pool: Vec<String> = super::std_methods::KNOWN_METHODS.iter().map(|m| m.to_string()).collect();
        match (closest(method, pool.iter()), span) {
            (Some(best), Some(sp)) => {
                d = d.with_help(format!("a method with a similar name exists: `{best}`"));
                d = d.with_fix(replace_fix(&sp, &best, format!("call `{best}` instead")));
            }
            _ => d = d.with_help("check the method name; see the standard library reference"),
        }
        d.maturity = Some("heuristic".to_string());
        self.cx.out.push(d);
    }

    fn kind_of(&self, e: &Expression<'_>) -> Option<(Kind, bool)> {
        match e {
            Expression::Literal { value, .. } => rules::literal_kind(value).map(|k| (k, false)),
            Expression::Identifier { name, .. } => self.scalars.get(name).copied(),
            Expression::Call { function, .. } => {
                let Expression::Identifier { name, .. } = &**function else { return None };
                if self.locals.contains(name) && !self.cx.idx.fns.contains_key(name) {
                    return None;
                }
                let Some([info]) = self.cx.idx.fns.get(name).map(Vec::as_slice) else { return None };
                if info.generic {
                    return None;
                }
                info.ret.as_ref().and_then(rules::type_kind).map(|k| (k, true))
            }
            _ => None,
        }
    }


    fn mismatch_diag(&self, expected: Kind, found: Kind, what: &str, span: Option<Span>) -> Diagnostic {
        let (e, f) = (rules::display_kind(expected), rules::display_kind(found));
        let mut d = Diagnostic::error("WJ0003", format!("mismatched types: expected `{e}`, found `{f}`{what}"));
        if let Some(sp) = span {
            d = d.at(sp.with_label(format!("expected `{e}`, found `{f}`")));
        }
        d.with_help(format!("make the value a `{e}`, or change the declaration"))
    }

    /// `if 3 { .. }` / `while name { .. }`: the condition must be `bool`.
    fn condition(&mut self, cond: &Expression<'_>, location: &SourceLocation) {
        let Some((k, _)) = self.kind_of(cond) else { return };
        if k == Kind::Bool {
            return;
        }
        let span = self.operand_span(cond).or_else(|| self.cx.loc.word(location, "if"));
        let d = self.mismatch_diag(Kind::Bool, k, " in condition", span);
        self.cx.out.push(d);
    }

    /// `x = value` where `x` has a known scalar kind that `value` cannot have.
    fn assignment(&mut self, target: &Expression<'_>, value: &Expression<'_>) {
        let Expression::Identifier { name, .. } = target else { return };
        let Some((lk, _)) = self.scalars.get(name).copied() else { return };
        let Some((rk, rdeclared)) = self.kind_of(value) else { return };
        if matches!((lk, rk), (Kind::Int, Kind::Float) | (Kind::Float, Kind::Int)) {
            return; // `numeric_flow` judges int against float
        }
        let literal = matches!(value, Expression::Literal { .. });
        let ok = lk == rk || (lk == Kind::Float && rk == Kind::Int && (literal || !rdeclared));
        if ok {
            return;
        }
        let span = self.operand_span(value);
        let d = self.mismatch_diag(lk, rk, &format!(" in assignment to `{name}`"), span);
        self.cx.out.push(d);
    }

    /// `Some("Result")` / `Some("Option")` when `call` is a plain call of a function that returns one (never a scalar).
    fn wrapped_result(&self, call: &Expression<'_>) -> Option<&'static str> {
        let Expression::Call { function, .. } = call else { return None };
        let Expression::Identifier { name, .. } = &**function else { return None };
        if name.contains("::") || (self.locals.contains(name) && !self.cx.idx.fns.contains_key(name)) {
            return None;
        }
        let Some([info]) = self.cx.idx.fns.get(name).map(Vec::as_slice) else { return None };
        match &info.ret {
            _ if info.generic => None,
            Some(Type::Result(..)) => Some("Result"),
            Some(Type::Option(_)) => Some("Option"),
            _ => None,
        }
    }

    /// `let x: string = f(..)` or a scalar-returning tail `f(..)` where `f` returns a `Result` / `Option`.
    fn wrapper_mismatch(&mut self, want: &Type, value: &Expression<'_>, what: &str) {
        let (Some(k), Some(found)) = (rules::type_kind(want), self.wrapped_result(value)) else { return };
        let e = rules::display_kind(k);
        let Expression::Call { function, .. } = value else { return };
        let mut d = Diagnostic::error("WJ0003", format!("mismatched types: expected `{e}`, found `{found}`{what}"));
        if let Some(sp) = self.operand_span(function) {
            d = d.at(sp.with_label(format!("expected `{e}`, found `{found}`")));
        }
        self.cx.out.push(d.with_help(format!("handle the {found}: `match`, `?`, or `?? default`")));
    }

    /// `let x: int = f(..)` where `f` returns another scalar kind.
    fn let_from_call(&mut self, ty: &Type, value: &Expression<'_>) {
        if matches!(value, Expression::Literal { .. }) {
            return;
        }
        self.wrapper_mismatch(ty, value, " in initializer");
        let (Some(want), Some((got, true))) = (rules::type_kind(ty), self.kind_of(value)) else { return };
        if want == got || matches!((want, got), (Kind::Int, Kind::Float) | (Kind::Float, Kind::Int)) {
            return; // `numeric_flow` judges int against float
        }
        let span = match value {
            Expression::Call { function, .. } => self.operand_span(function),
            other => self.operand_span(other),
        };
        let d = self.mismatch_diag(want, got, " in initializer", span);
        self.cx.out.push(d);
    }

    /// `let x: Name = ..` where `Name` is declared nowhere (WJ0005).
    fn annotation(&mut self, ty: &Type, location: &SourceLocation) {
        let mut names = Vec::new();
        custom_names(ty, &mut names);
        let idx: &'a Index = self.cx.idx;
        for n in names {
            if n.contains("::")
                || n == "Self"
                || idx.types.contains(&n)
                || idx.generic_names.contains(&n)
                || self.cx.names.has_value(&n)
                || self.cx.names.glob
                || self.cx.names.external
                || is_std_name(&n)
                || PRELUDE_TYPES.contains(&n.as_str())
                || crate::type_classification::is_known_copy_aggregate(&n)
                || crate::type_classification::is_copy_primitive(&n)
                || STD_TYPE_NAMES.contains(&n.as_str())
            {
                continue;
            }
            let mut d = Diagnostic::error("WJ0005", format!("cannot find type `{n}` in this scope"));
            let span = self.cx.loc.word(location, &n).or_else(|| self.cx.loc.first_use(&n));
            if let Some(sp) = span {
                d = d.at(sp.with_label("not found in this scope"));
            }
            let pool: Vec<String> = idx.types.iter().cloned().collect();
            d = match closest(&n, pool.iter()) {
                Some(best) => d.with_help(format!("a type with a similar name exists: `{best}`")),
                None => d.with_help("define it, or import it with `use`".to_string()),
            };
            self.cx.out.push(d);
        }
    }

    /// `Enum::Variant` where `Enum` is a project enum without that variant (WJ0030).
    fn variant_path(&mut self, path: &str, location: &SourceLocation) {
        let Some((e, v)) = path.rsplit_once("::") else { return };
        let e = e.rsplit("::").next().unwrap_or(e);
        let idx: &'a Index = self.cx.idx;
        let Some(vs) = idx.variants.get(e) else { return };
        if vs.iter().any(|x| x == v)
            || idx.methods.get(e).is_some_and(|m| m.contains(v))
            || idx.blanket_methods.contains(v)
            || idx.opaque_impls.contains(e)
            || idx.structs.contains_key(e)
            || v.chars().all(|c| c.is_uppercase() || c == '_' || c.is_ascii_digit())
            || UNIVERSAL_ASSOC.contains(&v)
        {
            return;
        }
        let mut d = Diagnostic::error("WJ0030", format!("enum `{e}` has no variant named `{v}`"));
        let ix = &self.cx.loc.ix;
        let by_path = ix.text().find(&format!("{e}::{v}")).map(|i| ix.span(i + e.len() + 2, i + e.len() + 2 + v.len()));
        let span = self.cx.loc.word(&self.effective(location), v).or(by_path).or_else(|| self.cx.loc.first_use(v));
        if let Some(sp) = &span {
            d = d.at(sp.clone().with_label("no such variant"));
        }
        d = d.with_help(format!("`{e}` has the variants: {}", vs.join(", ")));
        if let (Some(best), Some(sp)) = (closest(v, vs.iter()), span) {
            d = d.with_fix(replace_fix(&sp, &best, format!("use `{e}::{best}`")));
        }
        self.cx.out.push(d);
    }

    fn operand_span(&self, e: &Expression<'_>) -> Option<Span> {
        match e {
            Expression::Literal { value, location } => {
                let loc = self.effective(location);
                self.cx.loc.literal(&loc, value).or_else(|| match value {
                    Literal::String(s) => self.cx.loc.interpolated_string(s),
                    _ => None,
                })
            }
            Expression::Identifier { name, location } => self.cx.loc.word(&self.effective(location), name),
            _ => None,
        }
    }

    fn operands(&mut self, left: &Expression<'_>, op: crate::parser::BinaryOp, right: &Expression<'_>) {
        let (l, r) = (self.kind_of(left), self.kind_of(right));
        let strict = l.is_some_and(|k| k.1) && r.is_some_and(|k| k.1);
        if let Some(mut d) = rules::bad_operands(op, l.map(|k| k.0), r.map(|k| k.0), strict) {
            if let Some(sp) = self.operand_span(left).or_else(|| self.operand_span(right)) {
                d = d.at(sp.with_label("operand here"));
            }
            self.cx.out.push(d);
        }
        self.char_against_string(left, op, right, l.map(|k| k.0), r.map(|k| k.0));
        self.bitwise_around_comparison(left, op, right);
        self.ordering_needs_partial_ord(left, op, right);
    }

    /// `a < b` on a project struct or enum orders it only when the type declares `PartialOrd` (`@derive(..)` or an
    /// `impl` block): the Rust build refuses it otherwise (E0369), so `wj check` does too and every backend agrees.
    fn ordering_needs_partial_ord(&mut self, left: &Expression<'_>, op: crate::parser::BinaryOp, right: &Expression<'_>) {
        use crate::parser::BinaryOp as B;
        if !matches!(op, B::Lt | B::Le | B::Gt | B::Ge) {
            return;
        }
        let idx: &'a Index = self.cx.idx;
        for operand in [left, right] {
            let Expression::Identifier { name, .. } = operand else { continue };
            let ty = if name == "self" { self.self_ty.clone() } else { self.typed.get(name).cloned() };
            let Some(ty) = ty else { continue };
            if self.generics.contains_key(&ty) || idx.satisfies(&ty, "PartialOrd") != Some(false) {
                continue;
            }
            let mut d = Diagnostic::error("WJ0017", format!("trait bound not satisfied: `{ty}: PartialOrd`"));
            if let Some(sp) = self.operand_span(operand) {
                d = d.at(sp.with_label(format!("`{ty}` does not declare `PartialOrd`")));
            }
            self.cx.out.push(d.with_help(format!(
                "ordering with `<`, `<=`, `>` or `>=` needs `PartialOrd` here: list it in `{ty}`'s `@derive(..)`, or write an `impl PartialOrd for {ty}` block"
            )));
            return;
        }
    }

    /// Integer-typed operand, judged from declarations and literals only (`None` when unsure).
    fn is_int_operand(&self, e: &Expression<'_>) -> bool {
        use crate::parser::BinaryOp as B;
        match e {
            Expression::Binary { left, op: B::Shl | B::Shr, .. } => self.is_int_operand(left),
            Expression::Binary { left, op: B::Add | B::Sub | B::Mul | B::Div | B::Mod | B::BitAnd | B::BitOr | B::BitXor, right, .. } => {
                self.is_int_operand(left) && self.is_int_operand(right)
            }
            other => self.kind_of(other).is_some_and(|k| k.0 == Kind::Int),
        }
    }

    /// `x & 1 == 0`: Windjammer binds `& ^ |` looser than comparisons (SPEC-EXPR-001), so this is `x & (1 == 0)`, an
    /// integer combined with a `bool`. Reported only when the other operand of the bitwise operator and an operand
    /// of the comparison are both integers by declaration, so a deliberate `flag & x == 3` (bool, bool) is silent.
    fn bitwise_around_comparison(&mut self, left: &Expression<'_>, op: crate::parser::BinaryOp, right: &Expression<'_>) {
        use crate::parser::BinaryOp as B;
        let Some(sym) = (match op { B::BitAnd => Some("&"), B::BitXor => Some("^"), B::BitOr => Some("|"), _ => None }) else { return };
        let is_cmp = |o: &B| matches!(o, B::Eq | B::Ne | B::Lt | B::Le | B::Gt | B::Ge);
        // (integer side, comparison operands, comparison on the right?)
        let (int_side, a, b, cmp_right, cmp_op) = match (left, right) {
            (l, Expression::Binary { left: a, op: cop, right: b, .. }) if is_cmp(cop) => (l, *a, *b, true, *cop),
            (Expression::Binary { left: a, op: cop, right: b, .. }, r) if is_cmp(cop) => (r, *a, *b, false, *cop),
            _ => return,
        };
        if !self.is_int_operand(int_side) || !(self.is_int_operand(a) || self.is_int_operand(b)) {
            return;
        }
        let cmp_sym = match cmp_op { B::Eq => "==", B::Ne => "!=", B::Lt => "<", B::Le => "<=", B::Gt => ">", _ => ">=" };
        let mut d = Diagnostic::error(
            "WJ0003",
            format!("mismatched types: `{sym}` binds looser than `{cmp_sym}` in Windjammer, so an integer is combined with a `bool`"),
        );
        // the operand next to the operator, then the whole group when the source is plain
        let near = if cmp_right { (int_side, a) } else { (b, int_side) };
        let first_span = self.operand_span(near.0);
        let last_span = self.operand_span(near.1);
        if let Some(sp) = self.operand_span(int_side) {
            d = d.at(sp.with_label(format!("`{sym}` is applied to the result of `{cmp_sym}`")));
        }
        if let (Some(fs), Some(ls)) = (first_span, last_span) {
            let text = self.cx.loc.ix.text();
            let between = text.get(fs.byte_end..ls.byte_start).unwrap_or("");
            if fs.byte_end <= ls.byte_start && between.trim() == sym {
                let whole = self.cx.loc.ix.span(fs.byte_start, ls.byte_end);
                let group = &text[fs.byte_start..ls.byte_end];
                let mut fix = replace_fix(&whole, &format!("({group})"), format!("group the `{sym}` first: ({group})"));
                fix.applicability = Applicability::MachineApplicable;
                d = d.with_fix(fix);
            }
        }
        let shown = if cmp_right { format!("(… {sym} …) {cmp_sym} …") } else { format!("… {cmp_sym} (… {sym} …)") };
        self.cx.out.push(d.with_help(format!(
            "in Windjammer `&`, `^` and `|` bind looser than comparisons, so write the grouping you mean, for example {shown}"
        )));
    }

    /// `ch == "?"` with `ch` a `char`: rustc rejects comparing `char` with `&str`, and the interpreter answers `false`.
    fn char_against_string(&mut self, left: &Expression<'_>, op: crate::parser::BinaryOp, right: &Expression<'_>, l: Option<Kind>, r: Option<Kind>) {
        if !rules::char_vs_string(op, l, r) {
            return;
        }
        let text = if l == Some(Kind::Str) { left } else { right };
        let mut d = Diagnostic::error("WJ0003", "mismatched types: expected `char`, found `string` in comparison");
        if let Some(sp) = self.operand_span(text) {
            d = d.at(sp.clone().with_label("expected `char`, found `string`"));
            if let Expression::Literal { value: Literal::String(s), .. } = text {
                if let Some(c) = rules::single_char_literal(s) {
                    let mut fix = replace_fix(&sp, &c, format!("compare with the char literal {c}"));
                    fix.applicability = Applicability::MachineApplicable;
                    d = d.with_fix(fix);
                }
            }
        }
        let help = match text {
            Expression::Literal { value: Literal::String(s), .. } if rules::single_char_literal(s).is_some() => {
                "a `char` is compared with a char literal in single quotes, for example `ch == '?'`".to_string()
            }
            Expression::Literal { .. } => "a `char` is one character: compare with a char literal such as `'?'`, or turn the char into text first with `ch.to_string()`".to_string(),
            _ => "compare like with like: turn the char into text with `ch.to_string()`, or compare with a char".to_string(),
        };
        self.cx.out.push(d.with_help(help));
    }

    /// `${x}` where `x` is a user struct/enum without a `Display` impl (WJ0017).
    fn display_args(&mut self, args: &[&Expression<'_>]) {
        let Some(Expression::Literal { value: Literal::String(fmt), .. }) = args.first().map(|a| &**a) else { return };
        let idx: &'a Index = self.cx.idx;
        for (display, arg) in rules::placeholders(fmt).into_iter().zip(args.iter().skip(1)) {
            let Expression::Identifier { name, location } = &**arg else { continue };
            let ty = if name == "self" { self.self_ty.clone() } else { self.typed.get(name).cloned() };
            let Some(ty) = ty else { continue };
            let user_type = self.known_struct_fields(&ty).is_some() || idx.variants.contains_key(&ty);
            // An inherent `to_string` makes `${x}` valid (codegen interpolates through it).
            let has_to_string = idx.methods.get(&ty).is_some_and(|m| m.contains("to_string"));
            if !display || !user_type || idx.display.contains(&ty) || idx.opaque_impls.contains(&ty) || has_to_string {
                continue;
            }
            let mut d = Diagnostic::error("WJ0017", format!("`{ty}` cannot be formatted with `${{..}}`: it does not implement `Display`"));
            let sp = self.cx.loc.word(&self.effective(location), name).or_else(|| self.cx.loc.first_use(name));
            if let Some(sp) = sp {
                d = d.at(sp.with_label("no `Display` for this type"));
            }
            self.cx.out.push(d.with_help(format!("format a field instead, use `${{{name}:?}}`, or implement `Display` for `{ty}`")));
        }
    }

    fn call_literals(&mut self, name: &str, arguments: &[(Option<String>, &Expression<'_>)]) {
        if name.contains("::") || self.locals.contains(name) {
            return;
        }
        let idx: &'a Index = self.cx.idx;
        let Some([info]) = idx.fns.get(name).map(Vec::as_slice) else { return };
        if info.generic || info.params.len() != arguments.len() || arguments.iter().any(|(l, _)| l.is_some()) {
            return;
        }
        for ((_, arg), ty) in arguments.iter().zip(&info.params) {
            // a struct literal of one struct where another is declared
            if let (Expression::StructLiteral { name: given, location, .. }, Type::Custom(want)) = (arg, ty) {
                let unique = |n: &str| matches!(idx.structs.get(n).map(Vec::as_slice), Some([s]) if !s.generic);
                if given != want && unique(given) && unique(want) {
                    let mut d = Diagnostic::error("WJ0003", format!("mismatched types: expected `{want}`, found `{given}` in argument of `{name}`"));
                    if let Some(sp) = self.cx.loc.word(location, given) {
                        d = d.at(sp.with_label(format!("expected `{want}`, found `{given}`")));
                    }
                    self.cx.out.push(d.with_help(format!("`{name}` takes a `{want}`")));
                }
            }
            if let Expression::Literal { value, location } = arg {
                let span = self.cx.loc.literal(location, value);
                let ctx = format!(" in argument of `{name}`");
                if let Some(d) = check_literal(value, ty, idx, span, &ctx) {
                    self.cx.out.push(d);
                }
            }
        }
    }
}

/// Could a field of this declared type hold something callable? Scalars, lists, options and tuples cannot.
fn may_be_callable(t: &Type) -> bool {
    !matches!(t, Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String | Type::Vec(_) | Type::Array(..) | Type::Tuple(_) | Type::Option(_) | Type::Result(..))
}

const PRELUDE_TYPES: &[&str] = &[
    "Vec", "String", "Option", "Result", "Box", "HashMap", "HashSet", "BTreeMap", "BTreeSet",
    "VecDeque", "Rc", "Arc", "RefCell", "Mutex", "Duration", "Instant",
];

impl Visitor for Checker<'_, '_, '_> {
    fn expr(&mut self, e: &Expression<'_>) {
        self.list_use_in_expr(e);
        match e {
            Expression::Call { function, arguments, .. } => {
                self.skip.insert(*function as *const Expression<'_> as usize);
                if let Expression::Identifier { name, location } = function {
                    self.generic_call_bounds(name, arguments);
                    self.call_literals(name, arguments);
                    self.numeric_arguments(Callee::Fn(name), arguments);
                    if name.contains("::") {
                        let loc = self.effective(location);
                        self.variant_path(name, &loc);
                    }
                }
            }
            Expression::Identifier { name, location } => {
                if !self.skip.contains(&(e as *const Expression<'_> as usize)) {
                    self.identifier(name, location);
                    if name.contains("::") {
                        let loc = self.effective(location);
                        self.variant_path(name, &loc);
                    }
                }
            }
            Expression::StructLiteral { name, fields, location } => {
                let loc = self.effective(location);
                self.struct_literal(name, fields, &loc);
                self.numeric_fields(name, fields);
            }
            Expression::FieldAccess { object, field, location } => {
                let loc = self.effective(location);
                self.field_access(object, field, &loc);
            }
            Expression::Binary { left, op, right, .. } => self.operands(left, *op, right),
            Expression::StructLiteral { name, location, .. } if name.contains("::") => {
                let loc = self.effective(location);
                self.variant_path(name, &loc);
            }
            Expression::MacroInvocation { name, args, .. } if name == "format" => {
                self.display_args(args);
                self.debug_of_iterator(args);
            }
            Expression::MethodCall { .. } if self.skip.contains(&(e as *const Expression<'_> as usize)) => {}
            Expression::MethodCall { object, method, arguments, location, .. } => {
                let loc = self.effective(location);
                if method == "slice" && self.slice_sugar_of_iterator(object, arguments, &loc) {
                    return;
                }
                self.method_call(object, method, &loc);
                self.numeric_arguments(Callee::Method(object, method), arguments);
            }
            _ => {}
        }
    }

    fn stmt(&mut self, s: &Statement<'_>) {
        if let Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_: Some(t), value, location, .. } = s {
            self.iterator_for_declared_list(n, t, value, location);
        }
        match s {
            Statement::If { condition, location, .. } | Statement::While { condition, location, .. } => {
                self.condition(condition, location)
            }
            Statement::Assignment { target, value, compound_op, .. } => {
                if compound_op.is_none() {
                    self.assignment(target, value);
                    self.numeric_assignment(target, value);
                }
            }
            Statement::Let { type_: Some(ty), value, location, .. } => {
                self.let_from_call(ty, value);
                self.numeric_into_type(ty, value, " in initializer");
                self.numeric_elements(ty, value, " in initializer");
                self.annotation(ty, location);
            }
            _ => {}
        }
        if let Statement::Match { arms, location, .. } = s {
            if let Some((e, missing)) = rules::non_exhaustive(self.cx.idx, arms) {
                let list = missing.iter().map(|v| format!("`{e}::{v}`")).collect::<Vec<_>>().join(", ");
                let mut d = Diagnostic::error("WJ0010", format!("non-exhaustive match: {list} not covered"));
                if let Some(sp) = self.cx.loc.word(location, "match") {
                    d = d.at(sp.with_label("patterns not covered"));
                }
                self.cx.out.push(d.with_help("add an arm for each missing variant, or a final `_` arm"));
            }
        }
        if let Statement::Return { value: Some(v), location, .. } = s {
            self.returned_iterator(v, location);
            if let Some(ty) = self.ret_ty.clone() {
                self.numeric_into_type(&ty, v, " in return value");
            }
        }
        if let (Statement::Return { value: Some(Expression::Literal { value, location }), .. }, Some(ty)) =
            (s, self.ret_ty.clone())
        {
            let span = self.cx.loc.literal(location, value);
            if let Some(d) = check_literal(value, &ty, self.cx.idx, span, " in return value") {
                self.cx.out.push(d);
            }
        }
        if let Statement::Let {
            type_: Some(ty),
            value: Expression::Literal { value, location },
            ..
        } = s
        {
            let span = self.cx.loc.literal(location, value);
            if let Some(d) = check_literal(value, ty, self.cx.idx, span, "") {
                self.cx.out.push(d);
            }
        }
    }

    fn pattern(&mut self, p: &Pattern<'_>) {
        if let Pattern::EnumVariant(path, _) = p {
            // Patterns carry no location; find the variant by name in the source.
            self.variant_path(path, &None);
        }
    }

    fn macro_enter(&mut self, e: &Expression<'_>) {
        self.macro_locs.push(e.location());
    }
    fn macro_exit(&mut self) {
        self.macro_locs.pop();
    }
}

/// Closest candidate by edit distance (at most a third of the name's length, at least one edit).
fn closest<'s>(name: &str, candidates: impl Iterator<Item = &'s String>) -> Option<String> {
    let max = (name.chars().count() / 3).clamp(1, 3);
    candidates
        .filter(|c| c.as_str() != name)
        .map(|c| (levenshtein_distance(name, c), c))
        .filter(|(d, _)| *d <= max)
        .min_by_key(|(d, c)| (*d, (*c).clone()))
        .map(|(_, c)| c.clone())
}

fn replace_fix(span: &Span, replacement: &str, description: String) -> Fix {
    Fix {
        description,
        applicability: Applicability::MaybeIncorrect,
        edits: vec![Edit {
            span: Span { label: None, ..span.clone() },
            replacement: replacement.to_string(),
        }],
    }
}

fn custom_names(t: &Type, out: &mut Vec<String>) {
    match t {
        Type::Custom(n) => out.push(n.clone()),
        Type::Parameterized(n, args) => {
            out.push(n.clone());
            args.iter().for_each(|a| custom_names(a, out));
        }
        Type::Option(a) | Type::Vec(a) | Type::Reference(a) | Type::MutableReference(a) | Type::Array(a, _) => {
            custom_names(a, out)
        }
        Type::Result(a, b) => {
            custom_names(a, out);
            custom_names(b, out);
        }
        Type::Tuple(ts) => ts.iter().for_each(|a| custom_names(a, out)),
        _ => {}
    }
}

/// Associated items every type has (so `Enum::default()` etc. are not flagged as variants).
const UNIVERSAL_ASSOC: &[&str] = &["default", "from", "new", "try_from", "from_str", "clone", "eq", "cmp", "fmt", "hash"];

/// Std / runtime type names usable in annotations without a visible declaration.
const STD_TYPE_NAMES: &[&str] = &[
    "Path", "PathBuf", "File", "SystemTime", "Ordering", "Range", "Regex", "Value", "Error", "Rc", "Arc", "Weak",
    "Cell", "RefCell", "Box", "Mutex", "RwLock", "Condvar", "Duration", "Instant", "Sender", "Receiver", "Channel",
    "Json", "Uuid", "Url", "Request", "Response", "Method", "StatusCode", "Headers", "Cow", "Pin", "PhantomData",
    "Chars", "Lines", "Iter", "IntoIter", "Peekable", "Entry", "Formatter", "Display", "Debug", "Send", "Sync",
    "Fn", "FnMut", "FnOnce", "Any", "TypeId", "NonZeroU32", "AtomicBool", "AtomicI32", "AtomicI64", "AtomicU32",
    "AtomicU64", "AtomicUsize", "Utf8Error", "ParseIntError", "ParseFloatError", "Infallible", "Self", "Sized",
    "Copy", "Eq", "Hash", "Hasher", "Add", "Sub", "Mul", "Div", "Neg", "Not", "Index", "Deref", "Drop", "Wrapping",
    "Reverse", "Bound", "RangeInclusive", "OsString", "ExitCode", "Stdin", "Stdout", "Stderr", "Command", "Child",
];
