use crate::CompilationTarget;

macro_rules! decorator_kinds {
    ($($variant:ident => $name:literal,)*) => {
        /// A decorator with a meaning to the compiler.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum DecoratorKind {
            $($variant,)*
        }

        impl DecoratorKind {
            /// Every kind, in declaration order.
            pub const ALL: &'static [DecoratorKind] = &[$(DecoratorKind::$variant,)*];

            /// The name written after `@`.
            pub const fn name(self) -> &'static str {
                match self {
                    $(DecoratorKind::$variant => $name,)*
                }
            }

            /// The kind a decorator name declares, if the compiler gives it a meaning.
            pub fn from_name(name: &str) -> Option<DecoratorKind> {
                match name {
                    $($name => Some(DecoratorKind::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

decorator_kinds! {
    // tests
    Test => "test",
    PropertyTest => "property_test",
    TestCases => "test_cases",
    Bench => "bench",
    // function behavior
    Async => "async",
    Durable => "durable",
    Timeout => "timeout",
    Profile => "profile",
    Requires => "requires",
    Ensures => "ensures",
    Invariant => "invariant",
    // effects (ADR-0021)
    Pure => "pure",
    Uses => "uses",
    Effect => "effect",
    // types
    Auto => "auto",
    Derive => "derive",
    Json => "json",
    Command => "command",
    Arg => "arg",
    // targets
    Export => "export",
    WasmBindgen => "wasm_bindgen",
    // game framework
    Component => "component",
    Game => "game",
    Init => "init",
    Update => "update",
    Render => "render",
    Render3d => "render3d",
    Input => "input",
    Cleanup => "cleanup",
    // shaders
    Vertex => "vertex",
    Fragment => "fragment",
    Compute => "compute",
    Uniform => "uniform",
    Storage => "storage",
    // std surface facts and documentation (std/rust_core.wji)
    Example => "example",
    // A std method that cannot fail: it never panics and runs no code of the caller's (`len`, `is_empty`). A std method
    // without it may fail, so its call is an effect the evaluation order keeps (SPEC-EXEC-011).
    CannotFail => "cannot_fail",
}

impl DecoratorKind {
    /// Is this one of the game loop's lifecycle hooks (`@init`, `@update`, `@render`, `@render3d`, `@input`, `@cleanup`)?
    pub fn is_game_lifecycle(self) -> bool {
        use DecoratorKind as K;
        matches!(self, K::Init | K::Update | K::Render | K::Render3d | K::Input | K::Cleanup)
    }
}

/// Centralized decorator classification system.
///
/// All knowledge about which decorators are valid for which backends
/// lives here, eliminating hardcoded `matches!()` checks scattered
/// across codegen files.
///
/// Decorator categories:
/// - GPU: Only valid in WGSL/shader backends (@vertex, @fragment, @compute)
/// - Framework: Handled by game framework, not emitted as attributes
/// - Backend-specific: Only valid for certain compilation targets
/// - Wrapping: Modify function body rather than emitting attributes
/// - Universal: Valid for all backends
pub struct DecoratorRegistry {
    gpu_decorators: Vec<&'static str>,
    framework_decorators: Vec<&'static str>,
    wrapping_decorators: Vec<&'static str>,
    wasm_only_decorators: Vec<&'static str>,
    internal_decorators: Vec<&'static str>,
}

impl DecoratorRegistry {
    pub fn new() -> Self {
        use DecoratorKind as K;
        let names = |kinds: &[K]| kinds.iter().map(|k| k.name()).collect::<Vec<_>>();
        Self {
            gpu_decorators: names(&[K::Vertex, K::Fragment, K::Compute]),
            framework_decorators: names(&[K::Component, K::Game, K::Init, K::Update, K::Render, K::Render3d, K::Input, K::Cleanup]),
            wrapping_decorators: names(&[K::Timeout, K::Bench, K::Profile, K::Requires, K::Ensures, K::PropertyTest, K::Invariant]),
            wasm_only_decorators: names(&[K::Export]),
            // consumed by the compiler: `@pure` / `@uses(..)` declare effects (ADR-0021), never Rust attributes
            internal_decorators: names(&[K::Async, K::Durable, K::Pure, K::Uses]),
        }
    }

    pub fn is_gpu_decorator(&self, name: &str) -> bool {
        self.gpu_decorators.contains(&name)
    }

    pub fn is_framework_decorator(&self, name: &str) -> bool {
        self.framework_decorators.contains(&name)
    }

    pub fn is_wrapping_decorator(&self, name: &str) -> bool {
        self.wrapping_decorators.contains(&name)
    }

    pub fn is_internal_decorator(&self, name: &str) -> bool {
        self.internal_decorators.contains(&name)
    }

    pub fn is_valid_for_backend(&self, name: &str, target: CompilationTarget) -> bool {
        if self.is_gpu_decorator(name) {
            return false;
        }
        if self.is_wasm_only(name) {
            return target == CompilationTarget::Wasm;
        }
        true
    }

    pub fn is_wasm_only(&self, name: &str) -> bool {
        self.wasm_only_decorators.contains(&name)
    }

    /// Returns all GPU decorator names. Used by `is_shader_file` to detect
    /// shader files from parsed AST without hardcoding decorator names.
    pub fn gpu_decorator_names(&self) -> &[&'static str] {
        &self.gpu_decorators
    }

    /// Should this decorator be skipped (not emitted) when generating
    /// attributes for the given backend?
    pub fn should_skip_for_backend(&self, name: &str, target: CompilationTarget) -> bool {
        if self.is_gpu_decorator(name) {
            return true;
        }
        if self.is_framework_decorator(name) {
            return true;
        }
        if self.is_internal_decorator(name) {
            return true;
        }
        if self.is_wasm_only(name) && target != CompilationTarget::Wasm {
            return true;
        }
        false
    }
}

impl Default for DecoratorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gpu_decorators_classified() {
        let reg = DecoratorRegistry::new();
        assert!(reg.is_gpu_decorator("vertex"));
        assert!(reg.is_gpu_decorator("fragment"));
        assert!(reg.is_gpu_decorator("compute"));
        assert!(!reg.is_gpu_decorator("test"));
    }

    #[test]
    fn test_framework_decorators_classified() {
        let reg = DecoratorRegistry::new();
        assert!(reg.is_framework_decorator("component"));
        assert!(reg.is_framework_decorator("game"));
        assert!(!reg.is_framework_decorator("test"));
    }

    #[test]
    fn test_should_skip_gpu_for_rust() {
        let reg = DecoratorRegistry::new();
        assert!(reg.should_skip_for_backend("vertex", CompilationTarget::Rust));
        assert!(reg.should_skip_for_backend("fragment", CompilationTarget::Rust));
        assert!(reg.should_skip_for_backend("compute", CompilationTarget::Rust));
    }

    #[test]
    fn test_should_not_skip_test_for_rust() {
        let reg = DecoratorRegistry::new();
        assert!(!reg.should_skip_for_backend("test", CompilationTarget::Rust));
    }

    #[test]
    fn test_export_only_for_wasm() {
        let reg = DecoratorRegistry::new();
        assert!(!reg.should_skip_for_backend("export", CompilationTarget::Wasm));
        assert!(reg.should_skip_for_backend("export", CompilationTarget::Rust));
    }

    #[test]
    fn test_profile_is_wrapping_decorator() {
        let reg = DecoratorRegistry::new();
        assert!(reg.is_wrapping_decorator("profile"));
    }
}
