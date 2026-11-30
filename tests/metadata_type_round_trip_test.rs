#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! Every `Type` a signature can hold is read back from `metadata.json` as it was written. A formal the reader
//! cannot parse (`Box<dyn Shape>` was one) drops the whole signature, and the dependent then guesses ownership.
//! Run parity: `tests/interpreter_projects/dep_borrowed_trait_object_vec`, `dep_mutating_trait_object_method`.

use windjammer::metadata::ModuleMetadata;
use windjammer::parser::Type;


/// One sample per `Type` variant. The `match` has no wildcard: a new variant does not compile until it has a
/// sample here, and the sample fails until `deserialize_type` reads it.
fn samples() -> Vec<Type> {
    let boxed = |t: Type| Box::new(t);
    let all = vec![
        Type::Int,
        Type::Int32,
        Type::Uint,
        Type::Float,
        Type::Bool,
        Type::String,
        Type::Custom("Registry".into()),
        Type::Generic("T".into()),
        Type::Parameterized("Box".into(), vec![Type::TraitObject("Shape".into())]),
        Type::Associated("Self".into(), "Item".into()),
        Type::TraitObject("Shape".into()),
        Type::ImplTrait("Describable".into()),
        Type::Option(boxed(Type::Int)),
        Type::Result(boxed(Type::Int), boxed(Type::String)),
        Type::Vec(boxed(Type::Parameterized("Box".into(), vec![Type::TraitObject("Shape".into())]))),
        Type::Array(boxed(Type::Custom("f32".into())), 16),
        Type::Reference(boxed(Type::Vec(boxed(Type::Parameterized("Box".into(), vec![Type::TraitObject("Shape".into())]))))),
        Type::MutableReference(boxed(Type::Custom("Registry".into()))),
        Type::RawPointer { mutable: true, pointee: boxed(Type::Custom("u8".into())) },
        Type::Tuple(vec![Type::Int, Type::TraitObject("Shape".into())]),
        Type::Infer,
        Type::FunctionPointer { params: vec![Type::Int, Type::String], return_type: Some(boxed(Type::Bool)) },
        Type::ClosureTrait { kind: "FnMut".into(), params: vec![Type::Int, Type::Vec(boxed(Type::String))], return_type: Some(boxed(Type::Option(boxed(Type::Int)))), dynamic: true },
        Type::ClosureTrait { kind: "Fn".into(), params: vec![], return_type: None, dynamic: false },
    ];
    for t in &all {
        match t {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool | Type::String | Type::Infer => {}
            Type::Custom(_) | Type::Generic(_) | Type::Parameterized(..) | Type::Associated(..) => {}
            Type::TraitObject(_) | Type::ImplTrait(_) | Type::Option(_) | Type::Result(..) | Type::Vec(_) => {}
            Type::Array(..) | Type::Reference(_) | Type::MutableReference(_) | Type::RawPointer { .. } => {}
            Type::Tuple(_) | Type::FunctionPointer { .. } | Type::ClosureTrait { .. } => {}
        }
    }
    all
}

#[test]
fn every_type_variant_round_trips() {
    for ty in samples() {
        let text = ModuleMetadata::serialize_type(&ty);
        assert_eq!(ModuleMetadata::deserialize_type(&text), Some(ty), "`{text}` must be read back as written");
    }
}
