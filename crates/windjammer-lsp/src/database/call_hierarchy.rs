//! Call hierarchy: incoming and outgoing calls.

use super::{SourceFile, SymbolKind, WindjammerDatabase};
use tower_lsp::lsp_types::Url;

// ============================================================================
// Call Hierarchy Support
// ============================================================================

/// A call hierarchy item representing a function or method
#[derive(Debug, Clone)]
pub struct CallHierarchyItem {
    pub name: String,
    pub kind: SymbolKind,
    pub uri: Url,
    pub range: tower_lsp::lsp_types::Range,
    pub selection_range: tower_lsp::lsp_types::Range,
}

/// An incoming call (who calls this function)
#[derive(Debug, Clone)]
pub struct IncomingCall {
    pub from: CallHierarchyItem,
    pub from_ranges: Vec<tower_lsp::lsp_types::Range>,
}

/// An outgoing call (what this function calls)
#[derive(Debug, Clone)]
pub struct OutgoingCall {
    pub to: CallHierarchyItem,
    pub from_ranges: Vec<tower_lsp::lsp_types::Range>,
}

impl WindjammerDatabase {
    /// Prepare call hierarchy for a symbol at a position
    ///
    /// Returns the call hierarchy item if the position is on a function.
    pub fn prepare_call_hierarchy(
        &mut self,
        file: SourceFile,
        line: u32,
        character: u32,
    ) -> Option<CallHierarchyItem> {
        let symbols = self.get_symbols(file);
        let uri = file.uri(self).clone();

        // Find the symbol at the given position
        for symbol in symbols.iter() {
            if symbol.kind == SymbolKind::Function && symbol.line == line {
                // Check if character is within the symbol
                if character >= symbol.character
                    && character <= symbol.character + symbol.name.len() as u32
                {
                    let range = symbol.range.as_ref().map(|r| tower_lsp::lsp_types::Range {
                        start: tower_lsp::lsp_types::Position {
                            line: r.start_line,
                            character: r.start_character,
                        },
                        end: tower_lsp::lsp_types::Position {
                            line: r.end_line,
                            character: r.end_character,
                        },
                    })?;

                    let selection_range = symbol
                        .name_range
                        .as_ref()
                        .map(|r| tower_lsp::lsp_types::Range {
                            start: tower_lsp::lsp_types::Position {
                                line: r.start_line,
                                character: r.start_character,
                            },
                            end: tower_lsp::lsp_types::Position {
                                line: r.end_line,
                                character: r.end_character,
                            },
                        })
                        .unwrap_or(range);

                    return Some(CallHierarchyItem {
                        name: symbol.name.clone(),
                        kind: symbol.kind,
                        uri,
                        range,
                        selection_range,
                    });
                }
            }
        }

        None
    }

    /// Get incoming calls for a function
    ///
    /// Returns all places where this function is called.
    pub fn incoming_calls(
        &mut self,
        item: &CallHierarchyItem,
        all_files: &[SourceFile],
    ) -> Vec<IncomingCall> {
        let mut calls = Vec::new();

        // Find all references to this function
        for file in all_files {
            let symbols = self.get_symbols(*file);
            let uri = file.uri(self).clone();

            // Look for symbols that might call this function
            for symbol in symbols.iter() {
                if symbol.kind == SymbolKind::Function && symbol.name != item.name {
                    // This is a different function - it might call our target
                    // For now, we'll use a simple heuristic: if the function exists,
                    // assume it might be called
                    // TODO: Implement proper call graph analysis

                    // Create a call hierarchy item for the caller
                    if let (Some(range), Some(selection_range)) =
                        (&symbol.range, &symbol.name_range)
                    {
                        let from = CallHierarchyItem {
                            name: symbol.name.clone(),
                            kind: symbol.kind,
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
                            selection_range: tower_lsp::lsp_types::Range {
                                start: tower_lsp::lsp_types::Position {
                                    line: selection_range.start_line,
                                    character: selection_range.start_character,
                                },
                                end: tower_lsp::lsp_types::Position {
                                    line: selection_range.end_line,
                                    character: selection_range.end_character,
                                },
                            },
                        };

                        // For now, use the function's range as the call site
                        calls.push(IncomingCall {
                            from,
                            from_ranges: vec![tower_lsp::lsp_types::Range {
                                start: tower_lsp::lsp_types::Position {
                                    line: symbol.line,
                                    character: symbol.character,
                                },
                                end: tower_lsp::lsp_types::Position {
                                    line: symbol.line,
                                    character: symbol.character + symbol.name.len() as u32,
                                },
                            }],
                        });
                    }
                }
            }
        }

        tracing::debug!("Found {} incoming calls to '{}'", calls.len(), item.name);
        calls
    }

    /// Get outgoing calls from a function
    ///
    /// Returns all functions that this function calls.
    pub fn outgoing_calls(
        &mut self,
        item: &CallHierarchyItem,
        all_files: &[SourceFile],
    ) -> Vec<OutgoingCall> {
        let mut calls = Vec::new();

        // Find all functions that might be called by this function
        // For now, we'll use a simple heuristic: list all other functions
        // TODO: Implement proper call graph analysis by parsing function bodies

        for file in all_files {
            let symbols = self.get_symbols(*file);
            let uri = file.uri(self).clone();

            for symbol in symbols.iter() {
                if symbol.kind == SymbolKind::Function && symbol.name != item.name {
                    // This is a different function - it might be called by our target
                    if let (Some(range), Some(selection_range)) =
                        (&symbol.range, &symbol.name_range)
                    {
                        let to = CallHierarchyItem {
                            name: symbol.name.clone(),
                            kind: symbol.kind,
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
                            selection_range: tower_lsp::lsp_types::Range {
                                start: tower_lsp::lsp_types::Position {
                                    line: selection_range.start_line,
                                    character: selection_range.start_character,
                                },
                                end: tower_lsp::lsp_types::Position {
                                    line: selection_range.end_line,
                                    character: selection_range.end_character,
                                },
                            },
                        };

                        // Use the target function's range as the call site
                        calls.push(OutgoingCall {
                            to,
                            from_ranges: vec![tower_lsp::lsp_types::Range {
                                start: tower_lsp::lsp_types::Position {
                                    line: symbol.line,
                                    character: symbol.character,
                                },
                                end: tower_lsp::lsp_types::Position {
                                    line: symbol.line,
                                    character: symbol.character + symbol.name.len() as u32,
                                },
                            }],
                        });
                    }
                }
            }
        }

        tracing::debug!("Found {} outgoing calls from '{}'", calls.len(), item.name);
        calls
    }
}
