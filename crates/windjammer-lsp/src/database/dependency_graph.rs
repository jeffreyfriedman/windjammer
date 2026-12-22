//! File dependency graph, cycles and coupling.

use super::{SourceFile, WindjammerDatabase};
use tower_lsp::lsp_types::Url;

// ============================================================================
// Dependency Analysis
// ============================================================================

/// A dependency between two files
#[derive(Debug, Clone)]
pub struct FileDependency {
    pub from: Url,
    pub to: Url,
    pub kind: DependencyKind,
}

/// The kind of dependency
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyKind {
    /// Direct import
    Import,
    /// Symbol reference
    SymbolReference,
    /// Type reference
    TypeReference,
}

/// Dependency graph for the workspace
#[derive(Debug, Clone)]
pub struct DependencyGraph {
    pub dependencies: Vec<FileDependency>,
    pub files: Vec<Url>,
}

impl DependencyGraph {
    /// Check if there are circular dependencies
    pub fn has_circular_dependencies(&self) -> bool {
        // Simple cycle detection using DFS
        let mut visited = std::collections::HashSet::new();
        let mut rec_stack = std::collections::HashSet::new();

        for file in &self.files {
            if self.has_cycle_util(file, &mut visited, &mut rec_stack) {
                return true;
            }
        }

        false
    }

    fn has_cycle_util(
        &self,
        file: &Url,
        visited: &mut std::collections::HashSet<Url>,
        rec_stack: &mut std::collections::HashSet<Url>,
    ) -> bool {
        if rec_stack.contains(file) {
            return true;
        }

        if visited.contains(file) {
            return false;
        }

        visited.insert(file.clone());
        rec_stack.insert(file.clone());

        // Check all dependencies
        for dep in &self.dependencies {
            if dep.from == *file && self.has_cycle_util(&dep.to, visited, rec_stack) {
                return true;
            }
        }

        rec_stack.remove(file);
        false
    }

    /// Get all dependencies of a file
    pub fn get_dependencies(&self, file: &Url) -> Vec<&FileDependency> {
        self.dependencies
            .iter()
            .filter(|d| d.from == *file)
            .collect()
    }

    /// Get all dependents of a file (who depends on this file)
    pub fn get_dependents(&self, file: &Url) -> Vec<&FileDependency> {
        self.dependencies.iter().filter(|d| d.to == *file).collect()
    }
}

impl WindjammerDatabase {
    /// Build a dependency graph for the workspace
    ///
    /// Analyzes imports and symbol references to build a complete dependency graph.
    pub fn build_dependency_graph(&mut self, files: &[SourceFile]) -> DependencyGraph {
        let mut dependencies = Vec::new();
        let file_uris: Vec<Url> = files.iter().map(|f| f.uri(self).clone()).collect();

        // Build import-based dependencies
        for file in files {
            let uri = file.uri(self).clone();
            let imports = self.get_imports(*file);

            for import_uri in imports.iter() {
                dependencies.push(FileDependency {
                    from: uri.clone(),
                    to: import_uri.clone(),
                    kind: DependencyKind::Import,
                });
            }
        }

        // Build symbol-based dependencies
        for file in files {
            let uri = file.uri(self).clone();
            let symbols = self.get_symbols(*file);

            // For each symbol in this file, check if it's used in other files
            for symbol in symbols.iter() {
                for other_file in files {
                    let other_uri = other_file.uri(self).clone();
                    if uri != other_uri {
                        let other_symbols = self.get_symbols(*other_file);
                        // Check if other file references this symbol
                        if other_symbols.iter().any(|s| s.name == symbol.name) {
                            dependencies.push(FileDependency {
                                from: other_uri.clone(),
                                to: uri.clone(),
                                kind: DependencyKind::SymbolReference,
                            });
                        }
                    }
                }
            }
        }

        tracing::debug!(
            "Built dependency graph with {} dependencies for {} files",
            dependencies.len(),
            files.len()
        );

        DependencyGraph {
            dependencies,
            files: file_uris,
        }
    }

    /// Find circular dependencies in the workspace
    pub fn find_circular_dependencies(&mut self, files: &[SourceFile]) -> Vec<Vec<Url>> {
        let graph = self.build_dependency_graph(files);
        let cycles = Vec::new();

        if graph.has_circular_dependencies() {
            // For now, just report that cycles exist
            // A full implementation would extract the actual cycles
            tracing::warn!("Circular dependencies detected in workspace");
        }

        cycles
    }

    /// Calculate coupling metrics for files
    ///
    /// Returns (afferent coupling, efferent coupling) for each file.
    /// Afferent = number of files that depend on this file
    /// Efferent = number of files this file depends on
    pub fn calculate_coupling(&mut self, files: &[SourceFile]) -> Vec<(Url, usize, usize)> {
        let graph = self.build_dependency_graph(files);
        let mut metrics = Vec::new();

        for file_uri in &graph.files {
            let afferent = graph.get_dependents(file_uri).len();
            let efferent = graph.get_dependencies(file_uri).len();
            metrics.push((file_uri.clone(), afferent, efferent));
        }

        metrics
    }
}
