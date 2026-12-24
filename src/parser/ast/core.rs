// AST Core Types - Circular dependencies
//
// This file contains types with circular dependencies that must stay together:
// Expression ↔ Statement ↔ Pattern
//
// Independent types have been extracted to separate modules.

// Import types from extracted modules
use crate::parser::ast::literals::{Literal, MacroDelimiter};
use crate::parser::ast::operators::{BinaryOp, CompoundOp, UnaryOp};
use crate::parser::ast::ownership::OwnershipHint;
use crate::parser::ast::types::{AssociatedType, SourceLocation, Type, TypeParam};

// ============================================================================
// PARAMETERS (depends on Pattern - circular)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Parameter<'ast> {
    pub name: String, // For simple parameters and backward compatibility
    pub pattern: Option<Pattern<'ast>>, // For pattern matching parameters
    pub type_: Type,
    pub ownership: OwnershipHint,
    pub is_mutable: bool, // Whether parameter is declared with 'mut' keyword
    pub decorators: Vec<Decorator<'ast>>, // GPU builtins, etc.
}

impl Parameter<'_> {
    /// The user pinned this text formal to `&String` with `@string_ref` (a declaration, not an inference).
    pub fn pins_string_ref(&self) -> bool {
        self.has_decorator("string_ref")
    }

    /// The user pinned this text formal to `&str` with `@str_ref`.
    pub fn pins_str_ref(&self) -> bool {
        self.has_decorator("str_ref")
    }

    pub fn has_decorator(&self, name: &str) -> bool {
        self.decorators.iter().any(|d| d.name == name)
    }
}

// ============================================================================
// DESUGARED FORMS
// ============================================================================

/// The method the parser lowers a range index to: `x[a..b]` is the call `x.<this>(a, b)`. A receiver whose own type
/// declares a method of this name is calling that method; the deciding layers ask the receiver's declaration.
pub const SLICE_SUGAR_METHOD: &str = "slice";

// ============================================================================
// DECORATORS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Decorator<'ast> {
    pub name: String,
    pub arguments: Vec<(String, &'ast Expression<'ast>)>, // Named arguments
}

// ============================================================================
// FUNCTIONS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionDecl<'ast> {
    pub name: String,
    pub is_pub: bool,                // Whether this function has pub visibility
    pub is_extern: bool,             // Whether this is an extern function (FFI)
    pub type_params: Vec<TypeParam>, // Generic type parameters with optional bounds: <T: Display, U>
    pub where_clause: Vec<(String, Vec<String>)>, // Where clause: [(type_param, [trait_bounds])]
    pub decorators: Vec<Decorator<'ast>>,
    pub is_async: bool,
    pub parameters: Vec<Parameter<'ast>>,
    pub return_type: Option<Type>,
    pub return_decorators: Vec<Decorator<'ast>>, // Decorators on return type (e.g., @location(0))
    pub body: Vec<&'ast Statement<'ast>>,        // Empty for extern functions
    pub parent_type: Option<String>, // The type name if this function is in an impl block
    /// `None` for inherent `impl Type`; `Some(trait)` for `impl Trait for Type` (disambiguates codegen).
    pub impl_trait: Option<String>,
    pub doc_comment: Option<String>, // Documentation comment (/// lines)
}

// ============================================================================
// STRUCTS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructField<'ast> {
    pub name: String,
    pub field_type: Type,
    pub decorators: Vec<Decorator<'ast>>,
    pub is_pub: bool,
    pub doc_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructDecl<'ast> {
    pub name: String,
    pub is_pub: bool,                // Whether this struct has pub visibility
    pub is_extern: bool,             // `extern struct` — opaque / linked type
    pub type_params: Vec<TypeParam>, // Generic type parameters with optional bounds: <T: Clone>
    pub where_clause: Vec<(String, Vec<String>)>, // Where clause: [(type_param, [trait_bounds])]
    pub fields: Vec<StructField<'ast>>,
    pub tuple_fields: Option<Vec<Type>>, // Tuple struct fields: struct Point(i32, i32)
    pub decorators: Vec<Decorator<'ast>>,
    pub doc_comment: Option<String>, // Documentation comment (/// lines)
}

// ============================================================================
// ENUMS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnumVariant {
    pub name: String,
    pub data: EnumVariantData,
    pub doc_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EnumVariantData {
    Unit,                        // Variant
    Tuple(Vec<Type>),            // Variant(T1, T2)
    Struct(Vec<(String, Type)>), // Variant { field1: T1, field2: T2 }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnumDecl {
    pub name: String,
    pub is_pub: bool,                // Whether this enum has pub visibility
    pub type_params: Vec<TypeParam>, // Generic type parameters: enum Option<T>, enum Result<T, E>
    pub variants: Vec<EnumVariant>,
    pub doc_comment: Option<String>, // Documentation comment (/// lines)
    /// Traits the user listed in `@derive(..)` on the enum; codegen adds them to the inferred set.
    pub derives: Vec<String>,
}

// ============================================================================
// STATEMENTS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Statement<'ast> {
    Let {
        pattern: Pattern<'ast>,
        mutable: bool,
        type_: Option<Type>,
        value: &'ast Expression<'ast>,
        /// Optional else block for let-else patterns (e.g., `let Some(x) = opt else { return }`)
        else_block: Option<Vec<&'ast Statement<'ast>>>,
        location: SourceLocation,
    },
    Const {
        name: String,
        type_: Type,
        value: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Static {
        name: String,
        mutable: bool,
        type_: Type,
        value: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Assignment {
        target: &'ast Expression<'ast>,
        value: &'ast Expression<'ast>,
        compound_op: Option<CompoundOp>,
        location: SourceLocation,
    },
    Return {
        value: Option<&'ast Expression<'ast>>,
        location: SourceLocation,
    },
    Expression {
        expr: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    If {
        condition: &'ast Expression<'ast>,
        then_block: Vec<&'ast Statement<'ast>>,
        else_block: Option<Vec<&'ast Statement<'ast>>>,
        location: SourceLocation,
    },
    Match {
        value: &'ast Expression<'ast>,
        arms: Vec<MatchArm<'ast>>,
        location: SourceLocation,
    },
    For {
        pattern: Pattern<'ast>,
        iterable: &'ast Expression<'ast>,
        body: Vec<&'ast Statement<'ast>>,
        /// Loop label without the quote: `'outer: for ...` is `Some("outer")`.
        label: Option<String>,
        location: SourceLocation,
    },
    Loop {
        body: Vec<&'ast Statement<'ast>>,
        label: Option<String>,
        location: SourceLocation,
    },
    While {
        condition: &'ast Expression<'ast>,
        body: Vec<&'ast Statement<'ast>>,
        label: Option<String>,
        location: SourceLocation,
    },
    Defer {
        statement: &'ast Statement<'ast>,
        location: SourceLocation,
    },
    /// `break`, `break 'label`, `break value`, `break 'label value` (value only for `loop`).
    Break {
        label: Option<String>,
        value: Option<&'ast Expression<'ast>>,
        location: SourceLocation,
    },
    Continue {
        label: Option<String>,
        location: SourceLocation,
    },
    Use {
        path: Vec<String>,
        alias: Option<String>,
        is_pub: bool, // THE WINDJAMMER WAY: Track pub use for re-exports
        location: SourceLocation,
    },
}

impl<'ast> Statement<'ast> {
    /// Get the source location of this statement (if available)
    pub fn location(&self) -> SourceLocation {
        match self {
            Statement::Let { location, .. } => location.clone(),
            Statement::Const { location, .. } => location.clone(),
            Statement::Static { location, .. } => location.clone(),
            Statement::Assignment { location, .. } => location.clone(),
            Statement::Return { location, .. } => location.clone(),
            Statement::Expression { location, .. } => location.clone(),
            Statement::If { location, .. } => location.clone(),
            Statement::Match { location, .. } => location.clone(),
            Statement::For { location, .. } => location.clone(),
            Statement::Loop { location, .. } => location.clone(),
            Statement::While { location, .. } => location.clone(),
            Statement::Defer { location, .. } => location.clone(),
            Statement::Break { location, .. } => location.clone(),
            Statement::Continue { location, .. } => location.clone(),
            Statement::Use { location, .. } => location.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MatchArm<'ast> {
    pub pattern: Pattern<'ast>,
    pub guard: Option<&'ast Expression<'ast>>, // Optional guard: if condition
    pub body: &'ast Expression<'ast>,
}

/// What a `select` arm waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectKind {
    /// `pat = rx.recv()`: `source` is the receiver.
    Recv,
    /// `pat = t.wait()`: `source` is the task.
    Wait,
    /// `_ = timeout(d)`: `source` is the duration.
    Timeout,
    /// `else`: runs when no arm is ready; `source` is `None`.
    Else,
}

/// One arm of `select { }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SelectArm<'ast> {
    pub kind: SelectKind,
    /// Bound to the received value / the task's value (`_` for a timeout); `Wildcard` for `else`.
    pub pattern: Pattern<'ast>,
    /// The receiver, task or duration expression (`None` for `else`).
    pub source: Option<&'ast Expression<'ast>>,
    pub body: &'ast Expression<'ast>,
}

// ============================================================================
// PATTERNS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EnumPatternBinding<'ast> {
    None,                                       // No parentheses: None, Empty
    Wildcard,                                   // Parentheses with wildcard: Some(_)
    Single(String),                             // Single binding: Some(x)
    Tuple(Vec<Pattern<'ast>>),                  // Multiple bindings: Rgb(r, g, b)
    Struct(Vec<(String, Pattern<'ast>)>, bool), // Struct pattern: Box { width: w, height: h }, bool=has_wildcard (..)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pattern<'ast> {
    Wildcard,
    Identifier(String),
    EnumVariant(String, EnumPatternBinding<'ast>), // Enum name, binding type
    Literal(Literal),
    /// Range pattern over integer / float / char literals: `1..=9`, `..=9`, `1..`, `'a'..'z'`.
    Range {
        start: Option<Literal>,
        end: Option<Literal>,
        inclusive: bool,
    },
    Tuple(Vec<Pattern<'ast>>),      // Tuple pattern: (a, b, c)
    Or(Vec<Pattern<'ast>>),         // Or pattern: pattern1 | pattern2 | pattern3
    Reference(&'ast Pattern<'ast>), // Reference pattern: &x
    Ref(String),                    // Ref binding: ref x (borrows without moving)
    RefMut(String),                 // RefMut binding: ref mut x (mutable borrow)
    MutBinding(String),             // Mut binding: mut x (takes ownership, allows mutation)
}

// ============================================================================
// EXPRESSIONS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Expression<'ast> {
    Literal {
        value: Literal,
        location: SourceLocation,
    },
    Identifier {
        name: String,
        location: SourceLocation,
    },
    Binary {
        left: &'ast Expression<'ast>,
        op: BinaryOp,
        right: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Unary {
        op: UnaryOp,
        operand: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Call {
        function: &'ast Expression<'ast>,
        arguments: Vec<(Option<String>, &'ast Expression<'ast>)>, // (label, expr)
        location: SourceLocation,
    },
    MethodCall {
        object: &'ast Expression<'ast>,
        method: String,
        type_args: Option<Vec<Type>>, // Turbofish: Vec::<int>::new()
        arguments: Vec<(Option<String>, &'ast Expression<'ast>)>, // (label, expr)
        location: SourceLocation,
    },
    FieldAccess {
        object: &'ast Expression<'ast>,
        field: String,
        location: SourceLocation,
    },
    StructLiteral {
        name: String,
        fields: Vec<(String, &'ast Expression<'ast>)>,
        location: SourceLocation,
    },
    MapLiteral {
        pairs: Vec<(&'ast Expression<'ast>, &'ast Expression<'ast>)>, // {key: value, ...}
        location: SourceLocation,
    },
    Range {
        start: &'ast Expression<'ast>,
        end: &'ast Expression<'ast>,
        inclusive: bool,
        location: SourceLocation,
    },
    Closure {
        parameters: Vec<String>,
        body: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Cast {
        expr: &'ast Expression<'ast>,
        type_: Type,
        /// Written `x.wrapping_as::<T>()` (SPEC-NUM-028): an integer keeps the low bits that fit `T`, on purpose.
        wrapping: bool,
        location: SourceLocation,
    },
    Index {
        object: &'ast Expression<'ast>,
        index: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Tuple {
        elements: Vec<&'ast Expression<'ast>>, // Tuple expression: (a, b, c)
        location: SourceLocation,
    },
    Array {
        elements: Vec<&'ast Expression<'ast>>, // Array expression: [a, b, c]
        location: SourceLocation,
    },
    MacroInvocation {
        name: String,
        args: Vec<&'ast Expression<'ast>>,
        delimiter: MacroDelimiter, // (), [], or {}
        is_repeat: bool,           // true for vec![x; n], false for vec![x, y]
        location: SourceLocation,
    },
    TryOp {
        expr: &'ast Expression<'ast>, // The ? operator
        location: SourceLocation,
    },
    Await {
        expr: &'ast Expression<'ast>, // The .await
        location: SourceLocation,
    },
    /// ADR-0004: `async f(x)` / `async { ... }` overlaps work on the current executor; evaluates to a `Task<T>`.
    /// `expr` is the call or the `Block`.
    AsyncCall {
        expr: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    /// ADR-0004: `spawn f(x)` / `spawn { ... }` runs work in parallel; evaluates to a `Task<T>`.
    /// `expr` is the call or the `Block`.
    SpawnCall {
        expr: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    /// ADR-0004 structured concurrency: `scope { ... }` runs its block, then waits for every task started inside it
    /// (also by those tasks); a task's panic propagates out of the scope. `body` is a `Block`; its value is the scope's.
    Scope {
        body: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    /// ADR-0004 `select { pat = rx.recv() => .., pat = t.wait() => .., _ = timeout(d) => .., else => .. }`: waits until
    /// one arm's source is ready and evaluates that arm (the first ready one in source order).
    Select {
        arms: Vec<SelectArm<'ast>>,
        location: SourceLocation,
    },
    Block {
        statements: Vec<&'ast Statement<'ast>>,
        is_unsafe: bool,
        location: SourceLocation,
    },
}

impl<'ast> Expression<'ast> {
    /// Get the source location of this expression (if available)
    pub fn location(&self) -> SourceLocation {
        match self {
            Expression::Literal { location, .. } => location.clone(),
            Expression::Identifier { location, .. } => location.clone(),
            Expression::Binary { location, .. } => location.clone(),
            Expression::Unary { location, .. } => location.clone(),
            Expression::Call { location, .. } => location.clone(),
            Expression::MethodCall { location, .. } => location.clone(),
            Expression::FieldAccess { location, .. } => location.clone(),
            Expression::StructLiteral { location, .. } => location.clone(),
            Expression::MapLiteral { location, .. } => location.clone(),
            Expression::Range { location, .. } => location.clone(),
            Expression::Closure { location, .. } => location.clone(),
            Expression::Cast { location, .. } => location.clone(),
            Expression::Index { location, .. } => location.clone(),
            Expression::Tuple { location, .. } => location.clone(),
            Expression::Array { location, .. } => location.clone(),
            Expression::MacroInvocation { location, .. } => location.clone(),
            Expression::TryOp { location, .. } => location.clone(),
            Expression::Await { location, .. } => location.clone(),
            Expression::AsyncCall { location, .. } => location.clone(),
            Expression::SpawnCall { location, .. } => location.clone(),
            Expression::Scope { location, .. } => location.clone(),
            Expression::Select { location, .. } => location.clone(),
            Expression::Block { location, .. } => location.clone(),
        }
    }
}

// Manual Hash implementation for Literal (needed because f64 doesn't implement Hash)
impl std::hash::Hash for Literal {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Literal::Int(i) => {
                0u8.hash(state);
                i.hash(state);
            }
            Literal::Wide(v) => {
                6u8.hash(state);
                v.hash(state);
            }
            Literal::IntSuffixed(i, suffix) => {
                5u8.hash(state);
                i.hash(state);
                suffix.hash(state);
            }
            Literal::Float(f) => {
                1u8.hash(state);
                // Hash the bit representation of the float
                f.to_bits().hash(state);
            }
            Literal::String(s) => {
                2u8.hash(state);
                s.hash(state);
            }
            Literal::Char(c) => {
                3u8.hash(state);
                c.hash(state);
            }
            Literal::Bool(b) => {
                4u8.hash(state);
                b.hash(state);
            }
        }
    }
}

// ============================================================================
// TRAITS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraitDecl<'ast> {
    pub name: String,
    pub generics: Vec<String>,    // Generic parameters like <T, U>
    pub supertraits: Vec<String>, // Supertrait bounds: trait Manager: Employee
    pub associated_types: Vec<AssociatedType>, // Associated type declarations: type Item;
    pub methods: Vec<TraitMethod<'ast>>,
    pub doc_comment: Option<String>, // Documentation comment (/// lines)
    /// Attributes on the trait: `@go(widen = "f64")` on a std surface trait (docs/design/table-driven-std-surface.md).
    pub decorators: Vec<Decorator<'ast>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TraitMethod<'ast> {
    pub name: String,
    /// Generic parameters of the method itself: `fn map<U: Clone>(self, ..)`.
    pub type_params: Vec<TypeParam>,
    pub parameters: Vec<Parameter<'ast>>,
    pub return_type: Option<Type>,
    pub is_async: bool,
    pub body: Option<Vec<&'ast Statement<'ast>>>, // None for trait definitions, Some for default impls
    pub doc_comment: Option<String>,              // Documentation comment (/// lines)
    /// Attributes on the method: `@uses(fs.read)`, `@pure` (ADR-0021 effect bounds), `@deprecated`, ...
    pub decorators: Vec<Decorator<'ast>>,
}

// ============================================================================
// IMPL BLOCKS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImplBlock<'ast> {
    pub type_name: String,
    /// The parsed type arguments written on the impl target (`Reg<int, V>` -> `[int, V]`); empty for a bare target.
    pub target_type_args: Vec<Type>,
    pub type_params: Vec<TypeParam>, // Generic type parameters with optional bounds: impl<T: Display> Box<T>
    pub where_clause: Vec<(String, Vec<String>)>, // Where clause: [(type_param, [trait_bounds])]
    pub trait_name: Option<String>, // None for inherent impl, Some for trait impl (without type args)
    pub trait_type_args: Option<Vec<Type>>, // Type arguments for generic trait impl: From<int> -> Some([Type::Int])
    pub associated_types: Vec<AssociatedType>, // Associated type implementations: type Item = i32;
    pub functions: Vec<FunctionDecl<'ast>>,
    pub decorators: Vec<Decorator<'ast>>,
    /// `extern impl` — signatures for FFI/linked code; same codegen shape as normal impl
    pub is_extern: bool,
}

// ============================================================================
// TOP-LEVEL ITEMS
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Item<'ast> {
    Function {
        decl: FunctionDecl<'ast>,
        location: SourceLocation,
    },
    Struct {
        decl: StructDecl<'ast>,
        location: SourceLocation,
    },
    Enum {
        decl: EnumDecl,
        location: SourceLocation,
    },
    Trait {
        decl: TraitDecl<'ast>,
        location: SourceLocation,
    },
    Impl {
        block: ImplBlock<'ast>,
        location: SourceLocation,
    },
    Const {
        name: String,
        is_pub: bool,
        type_: Type,
        value: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    Static {
        name: String,
        mutable: bool,
        type_: Type,
        value: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    /// Top-level macro invocation (`thread_local! { ... }`, etc.)
    Macro {
        doc_comment: Option<String>,
        expr: &'ast Expression<'ast>,
        location: SourceLocation,
    },
    ExternLet {
        name: String,
        type_: Type,
        decorators: Vec<Decorator<'ast>>,
        is_pub: bool,
        location: SourceLocation,
    },
    Use {
        path: Vec<String>,
        alias: Option<String>,
        is_pub: bool, // THE WINDJAMMER WAY: Track pub use for re-exports
        location: SourceLocation,
    }, // use std::fs as fs -> path=["std", "fs"], alias=Some("fs")
    Mod {
        name: String,
        items: Vec<Item<'ast>>,
        is_public: bool,
        location: SourceLocation,
    }, // mod ffi { ... }
    BoundAlias {
        name: String,
        traits: Vec<String>,
        location: SourceLocation,
    }, // bound Printable = Display + Debug
    TypeAlias {
        name: String,
        /// `type Pair<T> = (T, T)`: the alias's own generic parameters.
        type_params: Vec<TypeParam>,
        target: Type,
        is_pub: bool,
        location: SourceLocation,
    }, // pub type QuestStatus = QuestState
}

impl<'ast> Item<'ast> {
    /// Get the source location of this item (if available)
    pub fn location(&self) -> SourceLocation {
        match self {
            Item::Function { location, .. } => location.clone(),
            Item::Struct { location, .. } => location.clone(),
            Item::Enum { location, .. } => location.clone(),
            Item::Trait { location, .. } => location.clone(),
            Item::Impl { location, .. } => location.clone(),
            Item::Const { location, .. } => location.clone(),
            Item::Static { location, .. } => location.clone(),
            Item::Macro { location, .. } => location.clone(),
            Item::ExternLet { location, .. } => location.clone(),
            Item::Use { location, .. } => location.clone(),
            Item::Mod { location, .. } => location.clone(),
            Item::BoundAlias { location, .. } => location.clone(),
            Item::TypeAlias { location, .. } => location.clone(),
        }
    }
}

// ============================================================================
// PROGRAM
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Program<'ast> {
    pub items: Vec<Item<'ast>>,
    /// Keeps the arenas `items` borrow from alive (see `owner.rs`). Not part of equality or printing.
    pub(crate) owner: super::owner::AstOwner,
}

impl<'ast> Program<'ast> {
    /// A program whose items borrow from no arena (empty programs, hand-built test fixtures).
    pub fn new(items: Vec<Item<'ast>>) -> Self {
        Program { items, owner: super::owner::AstOwner::none() }
    }

    /// A program built from items that borrow from the arenas `owner` keeps alive.
    pub fn with_owner(items: Vec<Item<'ast>>, owner: super::owner::AstOwner) -> Self {
        Program { items, owner }
    }

    /// A program assembled from the items of `sources` (merged modules, filtered copies): it co-owns every
    /// arena the sources own, so the items cannot outlive their storage.
    pub fn from_items_of<'p>(items: Vec<Item<'ast>>, sources: impl IntoIterator<Item = &'p Program<'ast>>) -> Self
    where
        'ast: 'p,
    {
        Program { items, owner: super::owner::AstOwner::merge(sources.into_iter().map(|p| &p.owner)) }
    }

    /// The owner handle; clone it to keep this program's arenas alive past the program itself.
    pub fn owner(&self) -> &super::owner::AstOwner {
        &self.owner
    }
}
