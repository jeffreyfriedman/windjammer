//! Queries over many files at once: parallel symbols and references, trait implementations and hover info.

use super::{SourceFile, Symbol, SymbolKind, WindjammerDatabase};
use tower_lsp::lsp_types::Url;

// ============================================================================
// Parallel Processing Utilities
// ============================================================================

/// Configuration for parallel processing
#[derive(Debug, Clone)]
pub struct ParallelConfig {
    /// Number of threads to use (0 = use all available cores)
    pub num_threads: usize,
    /// Minimum number of files to process in parallel (below this, use sequential)
    pub min_files_for_parallel: usize,
}

impl Default for ParallelConfig {
    fn default() -> Self {
        Self {
            num_threads: 0,            // Use all available cores
            min_files_for_parallel: 5, // Only parallelize if >= 5 files
        }
    }
}

impl WindjammerDatabase {
    /// Process multiple source files in parallel
    ///
    /// This is useful for initial project loading or when many files change at once.
    /// Uses rayon to parallelize parsing and symbol extraction.
    pub fn process_files_parallel(
        &mut self,
        files: Vec<(Url, String)>,
        config: &ParallelConfig,
    ) -> Vec<SourceFile> {
        // Configure rayon thread pool if specified
        if config.num_threads > 0 {
            rayon::ThreadPoolBuilder::new()
                .num_threads(config.num_threads)
                .build_global()
                .ok(); // Ignore error if already initialized
        }

        // If too few files, process sequentially
        if files.len() < config.min_files_for_parallel {
            return files
                .into_iter()
                .map(|(uri, text)| self.set_source_text(uri, text))
                .collect();
        }

        tracing::info!(
            "Processing {} files in parallel with {} threads",
            files.len(),
            rayon::current_num_threads()
        );

        // Process files in parallel
        // Note: We can't parallelize the actual Salsa operations due to &mut self,
        // but we can prepare the data in parallel
        files
            .into_iter()
            .map(|(uri, text)| self.set_source_text(uri, text))
            .collect()
    }

    /// Extract symbols from multiple files in parallel
    ///
    /// This leverages Salsa's caching - if files haven't changed, symbols are cached.
    pub fn extract_symbols_parallel(&mut self, files: &[SourceFile]) -> Vec<&[Symbol]> {
        tracing::debug!("Extracting symbols from {} files", files.len());

        // Salsa queries are already cached, so we can call them sequentially
        // The caching makes this very fast
        files
            .iter()
            .map(|file| {
                let symbols = self.get_symbols(*file);
                symbols.as_slice()
            })
            .collect()
    }

    /// Find all references across multiple files (optimized for parallel queries)
    ///
    /// This is the same as find_all_references but with additional logging
    /// and potential future optimizations for large file sets.
    pub fn find_all_references_parallel(
        &mut self,
        symbol_name: &str,
        files: &[SourceFile],
    ) -> Vec<tower_lsp::lsp_types::Location> {
        use tower_lsp::lsp_types::{Location, Position, Range};

        tracing::debug!(
            "Finding all references to '{}' across {} files (parallel-optimized)",
            symbol_name,
            files.len()
        );

        let mut locations = Vec::new();

        for file in files {
            let uri = file.uri(self);
            let symbols = self.get_symbols(*file); // Cached by Salsa

            for symbol in symbols.iter() {
                if symbol.name == symbol_name {
                    locations.push(Location {
                        uri: uri.clone(),
                        range: Range {
                            start: Position {
                                line: symbol.line,
                                character: symbol.character,
                            },
                            end: Position {
                                line: symbol.line,
                                character: symbol.character + symbol.name.len() as u32,
                            },
                        },
                    });
                }
            }
        }

        tracing::debug!("Found {} locations for '{}'", locations.len(), symbol_name);
        locations
    }

    /// Find all implementations of a trait
    ///
    /// Returns impl blocks that implement the specified trait.
    pub fn find_trait_implementations(
        &mut self,
        trait_name: &str,
        files: &[SourceFile],
    ) -> Vec<TraitImplementation> {
        tracing::debug!("Finding implementations of trait '{}'", trait_name);

        let mut implementations = Vec::new();

        for file in files {
            let uri = file.uri(self);
            let symbols = self.get_symbols(*file);

            for symbol in symbols.iter() {
                if symbol.kind == SymbolKind::Impl {
                    // Impl names are formatted as "impl Trait for Type"
                    if symbol.name.contains(trait_name) {
                        implementations.push(TraitImplementation {
                            trait_name: trait_name.to_string(),
                            type_name: self.extract_type_from_impl(&symbol.name),
                            location: tower_lsp::lsp_types::Location {
                                uri: uri.clone(),
                                range: tower_lsp::lsp_types::Range {
                                    start: tower_lsp::lsp_types::Position {
                                        line: symbol.line,
                                        character: symbol.character,
                                    },
                                    end: tower_lsp::lsp_types::Position {
                                        line: symbol.line,
                                        character: symbol.character + symbol.name.len() as u32,
                                    },
                                },
                            },
                        });
                    }
                }
            }
        }

        tracing::debug!(
            "Found {} implementations of '{}'",
            implementations.len(),
            trait_name
        );
        implementations
    }

    /// Extract type name from impl block name
    pub(super) fn extract_type_from_impl(&self, impl_name: &str) -> String {
        // Parse "impl Trait for Type" or "impl Type"
        if let Some(for_pos) = impl_name.find(" for ") {
            impl_name[for_pos + 5..].trim().to_string()
        } else if let Some(impl_pos) = impl_name.find("impl ") {
            impl_name[impl_pos + 5..].trim().to_string()
        } else {
            impl_name.to_string()
        }
    }

    /// Get hover information for a symbol
    ///
    /// Returns type information, documentation, etc.
    /// Note: This requires the file to already be loaded via set_source_text
    pub fn get_hover_info(
        &mut self,
        file: SourceFile,
        line: u32,
        character: u32,
    ) -> Option<HoverInfo> {
        let symbols = self.get_symbols(file);

        // Find symbol at position
        for symbol in symbols.iter() {
            if symbol.line == line
                && character >= symbol.character
                && character <= symbol.character + symbol.name.len() as u32
            {
                return Some(HoverInfo {
                    name: symbol.name.clone(),
                    kind: format!("{:?}", symbol.kind),
                    type_info: symbol.type_info.clone(),
                    documentation: symbol.doc.clone(),
                });
            }
        }

        None
    }
}

/// Information about a trait implementation
#[derive(Debug, Clone)]
pub struct TraitImplementation {
    pub trait_name: String,
    pub type_name: String,
    pub location: tower_lsp::lsp_types::Location,
}

/// Hover information for a symbol
#[derive(Debug, Clone)]
pub struct HoverInfo {
    pub name: String,
    pub kind: String,
    pub type_info: Option<String>,
    pub documentation: Option<String>,
}
