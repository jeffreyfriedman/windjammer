//! The value types of the typed IR (docs in src/typing/MODULE.md): what a declaration spells, read as what the value is,
//! and how many declared types of the conformance corpus have no value type (`ValueType::Opaque`), which may
//! only fall. Also: the modules of `src/typing/` depend on each other one way.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use windjammer::lexer::Lexer;
use windjammer::parser::{Item, Parser};
use windjammer::typing::declarations::Declarations;
use windjammer::typing::value_type::{Core, ValueType, Why, Width};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The value type of each parameter, result and field `source` declares, by function or type name.
fn declared(source: &str) -> Vec<(String, ValueType)> {
    let source = source.replace("__SEED__", "1");
    let mut parser = Parser::new(Lexer::new(&source).tokenize_with_locations());
    let program = parser.parse().expect("the program parses");
    let d = Declarations::of(&program);
    let mut out = Vec::new();
    items(&program.items, &d, &mut out);
    out
}

fn items(items_: &[Item<'_>], d: &Declarations, out: &mut Vec<(String, ValueType)>) {
    let mut function = |name: String| {
        if let Some(s) = d.function(&name) {
            let all = s.params.iter().chain([&s.result]);
            out.extend(all.map(|t| (name.clone(), t.clone())));
        }
    };
    for item in items_ {
        match item {
            Item::Function { decl, .. } => function(decl.name.clone()),
            Item::Impl { block, .. } => {
                let ty = block.type_name.split('<').next().unwrap_or_default();
                for f in &block.functions {
                    function(format!("{ty}::{}", f.name));
                }
            }
            _ => {}
        }
    }
    for item in items_ {
        match item {
            Item::Struct { decl, .. } => {
                let f = d.fields(&decl.name).expect("a declared struct");
                out.extend(f.fields.iter().map(|(_, t)| (decl.name.clone(), t.clone())));
            }
            Item::Enum { decl, .. } => {
                for v in &decl.variants {
                    let path = format!("{}::{}", decl.name, v.name);
                    let f = d.fields(&path).expect("a declared variant");
                    out.extend(f.fields.iter().map(|(_, t)| (path.clone(), t.clone())));
                }
            }
            Item::Mod { items: inner, .. } => items(inner, d, out),
            _ => {}
        }
    }
}

#[test]
fn the_declared_types_of_the_conformance_corpus_have_value_types() {
    let dir = root().join("tests/conformance_programs");
    let (mut total, mut opaque) = (0, Vec::new());
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|x| x == "wj") {
            for (name, ty) in declared(&std::fs::read_to_string(&path).unwrap()) {
                total += 1;
                if let Some(why) = ty.opaque() {
                    let file = path.file_name().unwrap().to_string_lossy();
                    opaque.push(format!("  {file} {name}: {}", why.id()));
                }
            }
        }
    }
    assert!(total > 500, "the corpus is there: {total} declared types");
    assert!(
        opaque.is_empty(),
        "{} of {total} declared types have no value type:\n{}",
        opaque.len(),
        opaque.join("\n")
    );
}

/// Text is one type, a borrow is not a type, a number has its exact width, and an alias is what it names.
#[test]
fn a_declared_type_is_read_as_what_the_value_is() {
    let all: BTreeMap<String, ValueType> = declared(
        "type Row<T> = Vec<Option<T>>\n\
         struct Named<T> { a: string, b: u8, c: Map<string, T>, d: Row<int>, e: Self }\n\
         fn text(x: string) {}\n\
         fn width(x: usize) {}\n",
    )
    .into_iter()
    .filter(|(_, t)| *t != ValueType::Unit)
    .enumerate()
    .map(|(i, (n, t))| (format!("{i} {n}"), t))
    .collect();
    let types: Vec<&ValueType> = all.values().collect();
    let param = ValueType::Param("T".into());
    let row = ValueType::List(Box::new(ValueType::Optional(Box::new(ValueType::INT))));
    assert_eq!(
        types,
        [
            &ValueType::Text,
            &ValueType::INDEX,
            &ValueType::Text,
            &ValueType::Int {
                signed: false,
                width: Width::Bits(8)
            },
            &ValueType::Core(Core::Map, vec![ValueType::Text, param]),
            &row,
            &ValueType::Opaque(Why::Undeclared),
        ]
    );
}

/// A type only an output language has is not encoded: it is opaque, with that reason.
#[test]
fn a_type_of_an_output_language_has_no_value_type() {
    let all = declared("use std::rc::Rc\nfn hold(x: Rc<int>) {}\n");
    assert_eq!(all[0].1, ValueType::Opaque(Why::BackendType));
}

// ---- the modules of src/typing/ depend one way

/// `module -> the modules of the same folder it names`.
fn dependencies(sources: &[(String, String)]) -> BTreeMap<String, BTreeSet<String>> {
    let own: BTreeSet<&str> = sources.iter().map(|(n, _)| n.as_str()).collect();
    let mut out = BTreeMap::new();
    for (name, text) in sources {
        let mut on = BTreeSet::new();
        for prefix in ["super::", "crate::typing::"] {
            for (i, _) in text.match_indices(prefix) {
                let rest = &text[i + prefix.len()..];
                let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
                let module = &rest[..end.unwrap_or(rest.len())];
                if own.contains(module) && module != name {
                    on.insert(module.to_string());
                }
            }
        }
        out.insert(name.clone(), on);
    }
    out
}

/// The modules that are left when every module that depends on nothing left is taken away: a cycle, and what is on top.
fn in_a_cycle(mut graph: BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    while let Some(free) = graph
        .iter()
        .find(|(_, on)| on.is_empty())
        .map(|(n, _)| n.clone())
    {
        graph.remove(&free);
        graph.values_mut().for_each(|on| {
            on.remove(&free);
        });
    }
    graph.into_keys().collect()
}

fn typing_sources(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root.join("src/typing")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        if path.extension().is_some_and(|x| x == "rs") && name != "mod" {
            out.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
    out
}

#[test]
fn the_modules_of_the_typed_ir_depend_one_way() {
    let mut sources = typing_sources(&root());
    let graph = dependencies(&sources);
    assert!(!graph["declarations"].is_empty(), "{graph:?}");
    assert_eq!(in_a_cycle(graph), Vec::<String>::new());
    // The check itself: one use back up is a cycle.
    let low = sources.iter_mut().find(|(n, _)| n == "value_type").unwrap();
    low.1.push_str("use super::declarations::Declarations;\n");
    let cycle = in_a_cycle(dependencies(&sources));
    assert!(cycle.contains(&"value_type".to_string()), "{cycle:?}");
}
