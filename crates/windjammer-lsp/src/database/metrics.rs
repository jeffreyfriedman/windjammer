//! File and workspace metrics.

use super::{SourceFile, SymbolKind, WindjammerDatabase};
use tower_lsp::lsp_types::Url;

// ============================================================================
// Code Metrics
// ============================================================================

/// Metrics for a single file
#[derive(Debug, Clone)]
pub struct FileMetrics {
    pub uri: Url,
    pub lines_of_code: usize,
    pub num_functions: usize,
    pub num_structs: usize,
    pub num_enums: usize,
    pub num_traits: usize,
    pub avg_function_length: f64,
    pub max_function_length: usize,
    pub complexity_score: usize,
}

/// Metrics for the entire workspace
#[derive(Debug, Clone)]
pub struct WorkspaceMetrics {
    pub total_files: usize,
    pub total_lines: usize,
    pub total_functions: usize,
    pub total_structs: usize,
    pub total_enums: usize,
    pub total_traits: usize,
    pub avg_file_size: f64,
    pub largest_file: Option<(Url, usize)>,
}

impl WindjammerDatabase {
    /// Calculate metrics for a single file
    pub fn calculate_file_metrics(&mut self, file: SourceFile) -> FileMetrics {
        let uri = file.uri(self).clone();
        let text = file.text(self);
        let symbols = self.get_symbols(file);

        // Count lines of code (non-empty, non-comment lines)
        let lines_of_code = text
            .lines()
            .filter(|line| {
                let trimmed = line.trim();
                !trimmed.is_empty() && !trimmed.starts_with("//")
            })
            .count();

        // Count symbol types
        let num_functions = symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Function)
            .count();
        let num_structs = symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Struct)
            .count();
        let num_enums = symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Enum)
            .count();
        let num_traits = symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Trait)
            .count();

        // Calculate function lengths (approximate based on line count)
        let mut function_lengths = Vec::new();
        for symbol in symbols.iter() {
            if symbol.kind == SymbolKind::Function {
                if let Some(range) = &symbol.range {
                    let length = (range.end_line - range.start_line) as usize;
                    function_lengths.push(length);
                }
            }
        }

        let avg_function_length = if function_lengths.is_empty() {
            0.0
        } else {
            function_lengths.iter().sum::<usize>() as f64 / function_lengths.len() as f64
        };

        let max_function_length = function_lengths.iter().max().copied().unwrap_or(0);

        // Simple complexity score (based on number of symbols and LOC)
        let complexity_score = num_functions * 2 + num_structs + num_enums + num_traits;

        FileMetrics {
            uri,
            lines_of_code,
            num_functions,
            num_structs,
            num_enums,
            num_traits,
            avg_function_length,
            max_function_length,
            complexity_score,
        }
    }

    /// Calculate metrics for the entire workspace
    pub fn calculate_workspace_metrics(&mut self, files: &[SourceFile]) -> WorkspaceMetrics {
        let file_metrics: Vec<FileMetrics> = files
            .iter()
            .map(|f| self.calculate_file_metrics(*f))
            .collect();

        let total_files = file_metrics.len();
        let total_lines: usize = file_metrics.iter().map(|m| m.lines_of_code).sum();
        let total_functions: usize = file_metrics.iter().map(|m| m.num_functions).sum();
        let total_structs: usize = file_metrics.iter().map(|m| m.num_structs).sum();
        let total_enums: usize = file_metrics.iter().map(|m| m.num_enums).sum();
        let total_traits: usize = file_metrics.iter().map(|m| m.num_traits).sum();

        let avg_file_size = if total_files > 0 {
            total_lines as f64 / total_files as f64
        } else {
            0.0
        };

        let largest_file = file_metrics
            .iter()
            .max_by_key(|m| m.lines_of_code)
            .map(|m| (m.uri.clone(), m.lines_of_code));

        WorkspaceMetrics {
            total_files,
            total_lines,
            total_functions,
            total_structs,
            total_enums,
            total_traits,
            avg_file_size,
            largest_file,
        }
    }

    /// Find files that exceed size thresholds
    pub fn find_large_files(
        &mut self,
        files: &[SourceFile],
        threshold: usize,
    ) -> Vec<(Url, usize)> {
        files
            .iter()
            .map(|f| {
                let metrics = self.calculate_file_metrics(*f);
                (metrics.uri, metrics.lines_of_code)
            })
            .filter(|(_, loc)| *loc > threshold)
            .collect()
    }

    /// Find functions that exceed length thresholds
    pub fn find_long_functions(
        &mut self,
        files: &[SourceFile],
        threshold: usize,
    ) -> Vec<(Url, String, usize)> {
        let mut long_functions = Vec::new();

        for file in files {
            let uri = file.uri(self).clone();
            let symbols = self.get_symbols(*file);

            for symbol in symbols.iter() {
                if symbol.kind == SymbolKind::Function {
                    if let Some(range) = &symbol.range {
                        let length = (range.end_line - range.start_line) as usize;
                        if length > threshold {
                            long_functions.push((uri.clone(), symbol.name.clone(), length));
                        }
                    }
                }
            }
        }

        long_functions
    }
}
