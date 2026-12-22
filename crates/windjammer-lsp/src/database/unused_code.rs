//! Unused symbols.

use super::{SourceFile, SymbolKind, WindjammerDatabase};

// ============================================================================
// Unused Code Detection
// ============================================================================

/// Information about an unused symbol
#[derive(Debug, Clone)]
pub struct UnusedSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub location: tower_lsp::lsp_types::Location,
    pub reason: UnusedReason,
}

/// Reason why a symbol is considered unused
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusedReason {
    /// Symbol is never referenced
    NeverReferenced,
    /// Symbol is only referenced in dead code
    OnlyInDeadCode,
    /// Symbol is exported but never used
    ExportedButUnused,
}

impl WindjammerDatabase {
    /// Find all unused symbols in the workspace
    ///
    /// Returns symbols that are defined but never referenced.
    pub fn find_unused_symbols(&mut self, files: &[SourceFile]) -> Vec<UnusedSymbol> {
        let mut unused = Vec::new();

        // Build a set of all referenced symbol names
        let mut referenced_symbols = std::collections::HashSet::new();
        for file in files {
            let symbols = self.get_symbols(*file);
            for symbol in symbols.iter() {
                // Count how many times this symbol appears across all files
                let mut ref_count = 0;
                for other_file in files {
                    let other_symbols = self.get_symbols(*other_file);
                    ref_count += other_symbols
                        .iter()
                        .filter(|s| s.name == symbol.name)
                        .count();
                }

                // If it appears more than once, it's referenced somewhere
                if ref_count > 1 {
                    referenced_symbols.insert(symbol.name.clone());
                }
            }
        }

        // Find symbols that are defined but not referenced
        for file in files {
            let uri = file.uri(self).clone();
            let symbols = self.get_symbols(*file);

            for symbol in symbols.iter() {
                // Skip certain kinds that are typically entry points
                match symbol.kind {
                    SymbolKind::Const | SymbolKind::Static => continue, // May be used externally
                    _ => {}
                }

                // Check if this symbol is referenced
                if !referenced_symbols.contains(&symbol.name) {
                    // Only report if we have location information
                    if let Some(range) = &symbol.range {
                        unused.push(UnusedSymbol {
                            name: symbol.name.clone(),
                            kind: symbol.kind,
                            location: tower_lsp::lsp_types::Location {
                                uri: uri.clone(),
                                range: tower_lsp::lsp_types::Range {
                                    start: tower_lsp::lsp_types::Position {
                                        line: range.start_line,
                                        character: range.start_character,
                                    },
                                    end: tower_lsp::lsp_types::Position {
                                        line: range.end_line,
                                        character: range.end_character,
                                    },
                                },
                            },
                            reason: UnusedReason::NeverReferenced,
                        });
                    }
                }
            }
        }

        tracing::debug!("Found {} unused symbols", unused.len());
        unused
    }

    /// Find unused functions specifically
    ///
    /// This is a specialized version that only looks for unused functions.
    pub fn find_unused_functions(&mut self, files: &[SourceFile]) -> Vec<UnusedSymbol> {
        self.find_unused_symbols(files)
            .into_iter()
            .filter(|u| u.kind == SymbolKind::Function)
            .collect()
    }

    /// Find unused structs specifically
    pub fn find_unused_structs(&mut self, files: &[SourceFile]) -> Vec<UnusedSymbol> {
        self.find_unused_symbols(files)
            .into_iter()
            .filter(|u| u.kind == SymbolKind::Struct)
            .collect()
    }
}
