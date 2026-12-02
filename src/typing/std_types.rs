//! The runtime types a std module declares with an `impl` block (`std/sync/atomic.wj`: `impl AtomicI64 { fn new(v: int)
//! -> AtomicI64 .. }`), parsed with the Windjammer parser. The Rust backend reads the value slot of such a type (the
//! declared parameter of its constructor) instead of recognising the type by name. The parse is kept once per process
//! with the other derived stdlib tables (`crate::ir::stdlib_tables::std_value_slot`).

use crate::lexer::Token;
use crate::parser::ast::core::Item;
use crate::parser::Type;
use std::collections::{BTreeMap, BTreeSet};

/// The std files that declare runtime types with methods.
const SOURCES: &[(&str, &str)] = &[(
    "std/sync/atomic.wj",
    include_str!("../../std/sync/atomic.wj"),
)];

/// The types the std files declare with an `impl` block, read from their tokens (no parse), and the declared parameter
/// types of their methods, parsed the first time a declared type is asked for: a program that names no such type never
/// pays for the parse (`WJ_STAGE_COUNTERS` counts it).
pub struct StdTypes {
    declared: BTreeSet<String>,
    methods: std::sync::OnceLock<BTreeMap<(String, String), Vec<Type>>>,
}

impl StdTypes {
    pub fn parse() -> StdTypes {
        let mut declared = BTreeSet::new();
        for (_, source) in SOURCES {
            let tokens = crate::lexer::Lexer::new(source).tokenize_with_locations();
            for w in tokens.windows(2) {
                if let (Token::Impl, Token::Ident(name)) = (&w[0].token, &w[1].token) {
                    declared.insert(name.clone());
                }
            }
        }
        StdTypes {
            declared,
            methods: std::sync::OnceLock::new(),
        }
    }

    fn methods(&self) -> &BTreeMap<(String, String), Vec<Type>> {
        self.methods.get_or_init(|| {
            let mut table = BTreeMap::new();
            for (path, source) in SOURCES {
                let tokens = crate::lexer::Lexer::new(source).tokenize_with_locations();
                let program = crate::parser_impl::Parser::new(tokens)
                    .parse()
                    .unwrap_or_else(|e| panic!("{path} parses: {e}"));
                for item in &program.items {
                    let Item::Impl { block, .. } = item else {
                        continue;
                    };
                    if block.trait_name.is_some() {
                        continue;
                    }
                    for f in &block.functions {
                        let params = f
                            .parameters
                            .iter()
                            .filter(|p| p.name != "self")
                            .map(|p| p.type_.clone())
                            .collect();
                        table.insert((block.type_name.clone(), f.name.clone()), params);
                    }
                }
            }
            table
        })
    }

    /// The value slot of a std runtime type: the one parameter its declared constructor `new` takes (`AtomicI64` ->
    /// `int`). `None` for a type no std file declares this way.
    pub fn value_slot(&self, type_name: &str) -> Option<Type> {
        if !self.declared.contains(type_name) {
            return None;
        }
        match self
            .methods()
            .get(&(type_name.to_string(), "new".to_string()))?
            .as_slice()
        {
            [slot] => Some(slot.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_i64_slot_is_the_declared_constructor_parameter() {
        let t = StdTypes::parse();
        assert_eq!(t.value_slot("Counter"), None);
        assert!(
            t.methods.get().is_none(),
            "a type no std file declares must not cost a parse"
        );
        assert_eq!(t.value_slot("AtomicI64"), Some(Type::Int));
        let fetch_add = t
            .methods()
            .get(&("AtomicI64".to_string(), "fetch_add".to_string()))
            .expect("declared");
        assert_eq!(fetch_add.first(), Some(&Type::Int));
    }
}
