//! Code lenses: reference and implementation counts.

use super::{SourceFile, Symbol, SymbolKind, WindjammerDatabase};

// ============================================================================
// Code Lens Support
// ============================================================================

/// A code lens item that can be displayed above a symbol
#[derive(Debug, Clone)]
pub struct CodeLens {
    pub range: tower_lsp::lsp_types::Range,
    pub command: Option<CodeLensCommand>,
    pub data: Option<serde_json::Value>,
}

/// A command that can be executed from a code lens
#[derive(Debug, Clone)]
pub struct CodeLensCommand {
    pub title: String,
    pub command: String,
    pub arguments: Vec<serde_json::Value>,
}

impl WindjammerDatabase {
    /// Generate code lenses for a file
    ///
    /// Returns code lenses showing:
    /// - Reference counts for functions, structs, traits
    /// - Implementation counts for traits
    /// - Test run commands for test functions
    pub fn get_code_lenses(&mut self, file: SourceFile, all_files: &[SourceFile]) -> Vec<CodeLens> {
        let mut lenses = Vec::new();
        let file_uri = file.uri(self).clone();

        // Clone symbols to avoid borrow checker issues
        let symbols: Vec<Symbol> = self.get_symbols(file).to_vec();

        for symbol in symbols.iter() {
            // Skip symbols without ranges
            let range = match &symbol.range {
                Some(r) => tower_lsp::lsp_types::Range {
                    start: tower_lsp::lsp_types::Position {
                        line: r.start_line,
                        character: r.start_character,
                    },
                    end: tower_lsp::lsp_types::Position {
                        line: r.end_line,
                        character: r.end_character,
                    },
                },
                None => continue,
            };

            match symbol.kind {
                SymbolKind::Function | SymbolKind::Struct | SymbolKind::Trait => {
                    // Count references across all files
                    let ref_count = self.count_references(&symbol.name, all_files);

                    // Create reference count lens
                    let title = if ref_count == 1 {
                        format!("{} reference", ref_count)
                    } else {
                        format!("{} references", ref_count)
                    };

                    lenses.push(CodeLens {
                        range,
                        command: Some(CodeLensCommand {
                            title,
                            command: "windjammer.showReferences".to_string(),
                            arguments: vec![
                                serde_json::json!(symbol.name),
                                serde_json::json!(file_uri.to_string()),
                            ],
                        }),
                        data: None,
                    });

                    // For traits, also show implementation count
                    if symbol.kind == SymbolKind::Trait {
                        let impls = self.find_trait_implementations(&symbol.name, all_files);
                        let impl_count = impls.len();

                        let title = if impl_count == 1 {
                            format!("{} implementation", impl_count)
                        } else {
                            format!("{} implementations", impl_count)
                        };

                        lenses.push(CodeLens {
                            range,
                            command: Some(CodeLensCommand {
                                title,
                                command: "windjammer.showImplementations".to_string(),
                                arguments: vec![
                                    serde_json::json!(symbol.name),
                                    serde_json::json!(file_uri.to_string()),
                                ],
                            }),
                            data: None,
                        });
                    }
                }
                _ => {
                    // Other symbol kinds don't get code lenses for now
                }
            }
        }

        tracing::debug!("Generated {} code lenses for {}", lenses.len(), file_uri);
        lenses
    }

    /// Count references to a symbol across all files
    ///
    /// This is a helper for code lens generation.
    pub(super) fn count_references(&mut self, symbol_name: &str, files: &[SourceFile]) -> usize {
        let mut count = 0;

        for file in files {
            let symbols = self.get_symbols(*file);
            count += symbols.iter().filter(|s| s.name == symbol_name).count();
        }

        count
    }
}
