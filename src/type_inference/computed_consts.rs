//! The module constants whose value Rust can't evaluate at compile time: computed text (`"${N} items"`), a call of a
//! function or a method, and whatever is built from such a constant. The Rust backend builds one at its first use, so
//! every use must know which constants these are: the answer is read from the declarations of all files at once.

use crate::parser::{EnumVariantData, Expression, Item, Literal, Program, Statement};
use std::collections::{HashMap, HashSet};

/// Whether the value of a text constant is a `&'static str`: a literal, or the name of another text constant.
pub fn is_fixed_text(value: &Expression) -> bool {
    matches!(value, Expression::Literal { value: Literal::String(_), .. } | Expression::Identifier { .. })
}

/// The file an item is declared in, as the key of its constants (empty for a program that has no locations).
pub fn file_of(item: &Item) -> String {
    item.location().map(|l| l.file.to_string_lossy().to_string()).unwrap_or_default()
}

struct Constant<'p, 'ast> {
    file: String,
    module: Option<String>,
    name: &'p str,
    is_text: bool,
    value: &'p Expression<'ast>,
}

impl Constant<'_, '_> {
    fn keys(&self) -> impl Iterator<Item = String> + '_ {
        let by_module = self.module.iter().map(|m| format!("{m}::{}", self.name));
        std::iter::once(format!("{}::{}", self.file, self.name)).chain(by_module)
    }
}

/// The computed constants of `programs`, by `file::NAME` and `module::NAME`, and by the bare name when every declaration
/// of that name is one. `external`: those of the packages the programs use, as `load_computed_consts` names them.
pub fn computed_consts(programs: &[Program<'_>], external: HashSet<String>) -> HashSet<String> {
    let mut constants = Vec::new();
    let mut constructors = HashSet::new();
    let mut imports = HashMap::new();
    for program in programs {
        for item in &program.items {
            collect(item, None, &mut constants, &mut constructors);
        }
        let file = program.items.first().map(file_of).unwrap_or_default();
        imports.insert(file, crate::parser::use_imports::imported_paths(&program.items));
    }
    let mut computed = external;
    let is_computed = |c: &Constant, known: &HashSet<String>| {
        c.is_text && !is_fixed_text(c.value) || !c.is_text && Values { constructors: &constructors, known, file: &c.file, imports: &imports }.runs_code(c.value)
    };
    loop {
        let before = computed.len();
        let found: Vec<String> = constants.iter().filter(|c| is_computed(c, &computed)).flat_map(|c| c.keys()).collect();
        computed.extend(found);
        if computed.len() == before {
            break;
        }
    }
    let (built, plain): (Vec<_>, Vec<_>) = constants.iter().partition(|c| computed.contains(&format!("{}::{}", c.file, c.name)));
    let plain: HashSet<&str> = plain.iter().map(|c| c.name).collect();
    computed.retain(|name| !plain.contains(name.as_str()));
    computed.extend(built.iter().filter(|c| !plain.contains(c.name)).map(|c| c.name.to_string()));
    computed
}

fn collect<'p, 'ast>(item: &'p Item<'ast>, inline: Option<&str>, out: &mut Vec<Constant<'p, 'ast>>, constructors: &mut HashSet<String>) {
    match item {
        Item::Const { name, type_, value, .. } | Item::Static { name, type_, value, mutable: false, .. } => {
            let file = file_of(item);
            let module = inline.map(str::to_string).or_else(|| super::const_table::module_of_file(&file));
            let is_text = crate::codegen::rust::types::is_windjammer_text_type(type_);
            out.push(Constant { file, module, name, is_text, value });
        }
        Item::Enum { decl, .. } => {
            let payload = decl.variants.iter().filter(|v| matches!(v.data, EnumVariantData::Tuple(_)));
            constructors.extend(payload.map(|v| format!("{}::{}", decl.name, v.name)));
        }
        Item::Mod { name, items, .. } => items.iter().for_each(|sub| collect(sub, Some(name), out, constructors)),
        _ => {}
    }
}

struct Values<'a> {
    constructors: &'a HashSet<String>,
    known: &'a HashSet<String>,
    file: &'a str,
    imports: &'a HashMap<String, HashMap<String, String>>,
}

impl Values<'_> {
    fn runs_code(&self, e: &Expression<'_>) -> bool {
        match e {
            Expression::Literal { .. } => false,
            Expression::Identifier { name, .. } => self.names_computed(name),
            Expression::Unary { operand, .. } => self.runs_code(operand),
            Expression::Binary { left, right, .. } => self.runs_code(left) || self.runs_code(right),
            Expression::Cast { expr, .. } => self.runs_code(expr),
            Expression::FieldAccess { object, .. } => self.runs_code(object),
            Expression::Index { object, index, .. } => self.runs_code(object) || self.runs_code(index),
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements.iter().any(|x| self.runs_code(x)),
            Expression::StructLiteral { fields, .. } => fields.iter().any(|(_, x)| self.runs_code(x)),
            Expression::Call { function: Expression::Identifier { name, .. }, arguments, .. } => {
                let builds = matches!(name.as_str(), "Some" | "Ok" | "Err") || self.constructors.contains(two_last_segments(name));
                !builds || arguments.iter().any(|(_, x)| self.runs_code(x))
            }
            Expression::Block { statements, .. } => self.block_runs_code(statements),
            _ => true,
        }
    }

    fn names_computed(&self, name: &str) -> bool {
        let imported = self.imports.get(self.file).and_then(|names| names.get(name)).map(String::as_str);
        let path = imported.unwrap_or(name);
        self.known.contains(&format!("{}::{name}", self.file)) || path.contains("::") && self.known.contains(two_last_segments(path))
    }

    fn block_runs_code(&self, statements: &[&Statement<'_>]) -> bool {
        statements.iter().any(|s| match s {
            Statement::Expression { expr, .. } => self.runs_code(expr),
            Statement::If { condition, then_block, else_block, .. } => {
                self.runs_code(condition) || self.block_runs_code(then_block) || else_block.as_ref().is_some_and(|b| self.block_runs_code(b))
            }
            Statement::Match { value, arms, .. } => {
                self.runs_code(value) || arms.iter().any(|a| self.runs_code(a.body) || a.guard.is_some_and(|g| self.runs_code(g)))
            }
            _ => true,
        })
    }
}

/// `shapes::Kind::Other` names the variant `Kind::Other`, `lib::rules::MAX` the constant `rules::MAX`.
pub fn two_last_segments(path: &str) -> &str {
    match path.rmatch_indices("::").nth(1) {
        Some((at, _)) => &path[at + 2..],
        None => path,
    }
}
