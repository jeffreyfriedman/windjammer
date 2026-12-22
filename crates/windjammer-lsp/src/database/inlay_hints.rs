//! Inlay hints for types and parameters.

use super::{SourceFile, SymbolKind, WindjammerDatabase};

// ============================================================================
// Inlay Hints Support
// ============================================================================

/// An inlay hint that can be displayed inline in the editor
#[derive(Debug, Clone)]
pub struct InlayHint {
    pub position: tower_lsp::lsp_types::Position,
    pub label: String,
    pub kind: InlayHintKind,
    pub tooltip: Option<String>,
}

/// The kind of inlay hint
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlayHintKind {
    /// Type annotation (e.g., `: string`)
    Type,
    /// Parameter name (e.g., `x: `)
    Parameter,
}

impl WindjammerDatabase {
    /// Generate inlay hints for a file
    ///
    /// Returns inlay hints showing:
    /// - Type annotations for variables and return values
    /// - Parameter names in function calls
    pub fn get_inlay_hints(&mut self, file: SourceFile) -> Vec<InlayHint> {
        let mut hints = Vec::new();
        let symbols = self.get_symbols(file);

        for symbol in symbols.iter() {
            // Add type hints for symbols with type information
            if let Some(type_info) = &symbol.type_info {
                // Only add hints for functions (return types)
                if symbol.kind == SymbolKind::Function {
                    // Position hint after the function signature
                    if let Some(range) = &symbol.range {
                        hints.push(InlayHint {
                            position: tower_lsp::lsp_types::Position {
                                line: range.end_line,
                                character: range.end_character,
                            },
                            label: format!(": {}", type_info),
                            kind: InlayHintKind::Type,
                            tooltip: Some(format!("Return type of {}", symbol.name)),
                        });
                    }
                }
            }
        }

        tracing::debug!(
            "Generated {} inlay hints for {}",
            hints.len(),
            file.uri(self)
        );
        hints
    }

    /// Generate parameter hints for function calls
    ///
    /// This would analyze function call sites and show parameter names.
    /// For now, this is a placeholder that returns empty hints.
    pub fn get_parameter_hints(
        &mut self,
        _file: SourceFile,
        _line: u32,
        _character: u32,
    ) -> Vec<InlayHint> {
        // TODO: Implement parameter hint generation
        // This requires:
        // 1. Finding function call expressions in the AST
        // 2. Looking up the function definition
        // 3. Matching arguments to parameters
        // 4. Generating hints for each argument
        Vec::new()
    }
}
