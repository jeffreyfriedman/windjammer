// AST Module - Windjammer Abstract Syntax Tree
//
// Organized into domain-specific submodules:
// - Independent types (types, literals, operators, ownership)
// - Circular core (core.rs: Expression ↔ Statement ↔ Pattern)

// Core module with circular dependencies
pub mod core;
pub mod decorator_kind;

// Domain modules (extracted - independent, no circular deps)
pub mod builders;
pub mod json_attrs;
pub mod literals;
pub mod operators;
pub mod ownership;
pub mod owner;
pub mod types;

// Re-export from domain modules
pub use builders::*;
pub use decorator_kind::{DecoratorKind, DerivableTrait};
pub use json_attrs::{json_allows_unknown, json_rename};
pub use literals::*;
pub use operators::*;
pub use ownership::*;
pub use owner::{ArenaLedger, AstArenas, AstOwner};
pub use types::*;

// Re-export circular types from core module
// These types have circular dependencies and must stay together:
// Expression ↔ Statement ↔ Pattern
pub use core::{
    Decorator, EnumDecl, EnumPatternBinding, EnumVariant, EnumVariantData, Expression,
    FunctionDecl, ImplBlock, Item, MatchArm, Parameter, Pattern, Program, SelectArm, SelectKind, Statement, StructDecl,
    StructField, TraitDecl, TraitMethod, SLICE_SUGAR_METHOD,
};
