//! Workspace lints and their configuration.

use super::{SourceFile, SymbolKind, WindjammerDatabase};

// ============================================================================
// Diagnostics & Linting Engine
// ============================================================================

/// Diagnostic severity levels
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

/// Diagnostic category (inspired by golangci-lint)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticCategory {
    // Code Quality
    CodeComplexity,
    CodeStyle,
    CodeSmell,

    // Error Detection
    BugRisk,
    ErrorHandling,
    NilCheck,

    // Performance
    Performance,
    Memory,

    // Security
    Security,

    // Maintainability
    Naming,
    Documentation,
    Unused,

    // Dependencies
    Import,
    Dependency,
}

/// A diagnostic message
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub category: DiagnosticCategory,
    pub message: String,
    pub location: tower_lsp::lsp_types::Location,
    pub rule: String,
    pub suggestion: Option<String>,
    pub fix: Option<AutoFix>,
}

/// An automatic fix for a diagnostic
#[derive(Debug, Clone)]
pub struct AutoFix {
    pub description: String,
    pub edits: Vec<TextEdit>,
}

/// A text edit for auto-fixing
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: tower_lsp::lsp_types::Range,
    pub new_text: String,
}

/// Configuration for the linting engine
#[derive(Debug, Clone)]
pub struct LintConfig {
    pub max_function_length: usize,
    pub max_file_length: usize,
    pub max_complexity: usize,
    pub check_unused: bool,
    pub check_style: bool,
    pub check_performance: bool,
    pub check_security: bool,
    pub check_error_handling: bool,
    pub enable_autofix: bool,
}

impl Default for LintConfig {
    fn default() -> Self {
        Self {
            max_function_length: 50,
            max_file_length: 500,
            max_complexity: 10,
            check_unused: true,
            check_style: true,
            check_performance: true,
            check_security: true,
            check_error_handling: true,
            enable_autofix: false,
        }
    }
}

impl WindjammerDatabase {
    /// Run all linting checks on a workspace
    pub fn lint_workspace(&mut self, files: &[SourceFile], config: &LintConfig) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        // Check for unused code
        if config.check_unused {
            diagnostics.extend(self.check_unused_code(files, config));
        }

        // Check code complexity
        diagnostics.extend(self.check_complexity(files, config));

        // Check code style
        if config.check_style {
            diagnostics.extend(self.check_style(files, config));
        }

        // Check error handling
        if config.check_error_handling {
            diagnostics.extend(self.check_error_handling(files, config));
        }

        // Check performance
        if config.check_performance {
            diagnostics.extend(self.check_performance(files, config));
        }

        // Check security
        if config.check_security {
            diagnostics.extend(self.check_security(files, config));
        }

        // Check circular dependencies
        diagnostics.extend(self.check_circular_deps(files));

        tracing::info!("Linting complete: {} diagnostics found", diagnostics.len());
        diagnostics
    }

    /// Check for unused code (similar to unused, deadcode, varcheck)
    pub(super) fn check_unused_code(
        &mut self,
        files: &[SourceFile],
        config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let unused = self.find_unused_symbols(files);

        for symbol in unused {
            // Auto-fix: Can add #[allow(dead_code)] attribute
            let fix = if config.enable_autofix {
                Some(AutoFix {
                    description: format!("Add #[allow(dead_code)] to {}", symbol.name),
                    edits: vec![TextEdit {
                        range: symbol.location.range,
                        new_text: format!("#[allow(dead_code)]\n{}", symbol.name),
                    }],
                })
            } else {
                None
            };

            diagnostics.push(Diagnostic {
                severity: DiagnosticSeverity::Warning,
                category: DiagnosticCategory::Unused,
                message: format!(
                    "Unused {}: '{}'",
                    format!("{:?}", symbol.kind).to_lowercase(),
                    symbol.name
                ),
                location: symbol.location,
                rule: "unused-code".to_string(),
                suggestion: Some(format!(
                    "Remove unused {} or mark with #[allow(dead_code)]",
                    format!("{:?}", symbol.kind).to_lowercase()
                )),
                fix,
            });
        }

        diagnostics
    }

    /// Check code complexity (similar to gocyclo, gocognit, cyclop)
    pub(super) fn check_complexity(
        &mut self,
        files: &[SourceFile],
        config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        // Check function length
        let long_funcs = self.find_long_functions(files, config.max_function_length);
        for (uri, name, length) in long_funcs {
            diagnostics.push(Diagnostic {
                severity: DiagnosticSeverity::Warning,
                category: DiagnosticCategory::CodeComplexity,
                message: format!(
                    "Function '{}' is too long ({} lines, max {})",
                    name, length, config.max_function_length
                ),
                location: tower_lsp::lsp_types::Location {
                    uri,
                    range: tower_lsp::lsp_types::Range::default(),
                },
                rule: "function-length".to_string(),
                suggestion: Some(
                    "Consider breaking this function into smaller functions".to_string(),
                ),
                fix: None, // Complex refactoring, no auto-fix
            });
        }

        // Check file length
        let large_files = self.find_large_files(files, config.max_file_length);
        for (uri, loc) in large_files {
            diagnostics.push(Diagnostic {
                severity: DiagnosticSeverity::Info,
                category: DiagnosticCategory::CodeComplexity,
                message: format!(
                    "File is large ({} lines, max {})",
                    loc, config.max_file_length
                ),
                location: tower_lsp::lsp_types::Location {
                    uri,
                    range: tower_lsp::lsp_types::Range::default(),
                },
                rule: "file-length".to_string(),
                suggestion: Some("Consider splitting this file into multiple modules".to_string()),
                fix: None, // Complex refactoring, no auto-fix
            });
        }

        diagnostics
    }

    /// Check code style (similar to golint, revive, stylecheck)
    pub(super) fn check_style(
        &mut self,
        files: &[SourceFile],
        config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for file in files {
            let uri = file.uri(self).clone();
            let symbols = self.get_symbols(*file);

            for symbol in symbols.iter() {
                // Check naming conventions
                if symbol.kind == SymbolKind::Struct
                    && !symbol.name.chars().next().unwrap_or('a').is_uppercase()
                {
                    if let Some(range) = &symbol.name_range {
                        let capitalized = capitalize_first(&symbol.name);

                        // Auto-fix: Can rename the struct
                        let fix = if config.enable_autofix {
                            Some(AutoFix {
                                description: format!(
                                    "Rename '{}' to '{}'",
                                    symbol.name, capitalized
                                ),
                                edits: vec![TextEdit {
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
                                    new_text: capitalized.clone(),
                                }],
                            })
                        } else {
                            None
                        };

                        diagnostics.push(Diagnostic {
                            severity: DiagnosticSeverity::Warning,
                            category: DiagnosticCategory::Naming,
                            message: format!(
                                "Struct name '{}' should start with uppercase",
                                symbol.name
                            ),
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
                            rule: "naming-convention".to_string(),
                            suggestion: Some(format!("Rename to '{}'", capitalized)),
                            fix,
                        });
                    }
                }

                // Check for documentation
                if (symbol.kind == SymbolKind::Function || symbol.kind == SymbolKind::Struct)
                    && symbol.doc.is_none()
                {
                    if let Some(range) = &symbol.range {
                        diagnostics.push(Diagnostic {
                            severity: DiagnosticSeverity::Info,
                            category: DiagnosticCategory::Documentation,
                            message: format!(
                                "{:?} '{}' is missing documentation",
                                symbol.kind, symbol.name
                            ),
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
                            rule: "missing-docs".to_string(),
                            suggestion: Some(format!(
                                "Add documentation comment above {}",
                                symbol.name
                            )),
                            fix: None, // Cannot auto-generate meaningful docs
                        });
                    }
                }
            }
        }

        diagnostics
    }

    /// Check error handling (similar to errcheck, err113, errorlint)
    pub(super) fn check_error_handling(
        &mut self,
        files: &[SourceFile],
        _config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for file in files {
            let uri = file.uri(self).clone();
            let text = file.text(self);

            // Check for ignored errors (Result without .expect() or ?)
            if text.contains("Result<") && !text.contains("?") && !text.contains(".expect(") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    category: DiagnosticCategory::ErrorHandling,
                    message: "Potential unchecked Result type".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "unchecked-result".to_string(),
                    suggestion: Some(
                        "Use '?' operator or '.expect()' to handle errors".to_string(),
                    ),
                    fix: None, // Context-dependent
                });
            }

            // Check for panic! usage
            if text.contains("panic!(") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    category: DiagnosticCategory::BugRisk,
                    message: "Use of panic! can crash the program".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "avoid-panic".to_string(),
                    suggestion: Some("Consider returning Result<T, E> instead".to_string()),
                    fix: None, // Complex refactoring
                });
            }

            // Check for unwrap() usage
            if text.contains(".unwrap()") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    category: DiagnosticCategory::BugRisk,
                    message: "Use of .unwrap() can panic at runtime".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "avoid-unwrap".to_string(),
                    suggestion: Some(
                        "Use pattern matching or .expect() with a message".to_string(),
                    ),
                    fix: None, // Context-dependent
                });
            }
        }

        diagnostics
    }

    /// Check performance issues (similar to prealloc, perfsprint)
    pub(super) fn check_performance(
        &mut self,
        files: &[SourceFile],
        config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for file in files {
            let uri = file.uri(self).clone();
            let text = file.text(self);

            // Check for Vec without capacity hint
            if text.contains("Vec::new()") && text.contains("push(") {
                // Auto-fix: Can suggest with_capacity
                let fix = if config.enable_autofix {
                    Some(AutoFix {
                        description: "Use Vec::with_capacity() for better performance".to_string(),
                        edits: vec![TextEdit {
                            range: tower_lsp::lsp_types::Range::default(),
                            new_text: "Vec::with_capacity(capacity)".to_string(),
                        }],
                    })
                } else {
                    None
                };

                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Info,
                    category: DiagnosticCategory::Performance,
                    message: "Vec::new() followed by push() - consider pre-allocation".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "vec-prealloc".to_string(),
                    suggestion: Some("Use Vec::with_capacity(n) if you know the size".to_string()),
                    fix,
                });
            }

            // Check for inefficient string concatenation
            if text.contains("+ \"") || text.contains("+ '") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Info,
                    category: DiagnosticCategory::Performance,
                    message: "String concatenation with + creates temporary allocations"
                        .to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "string-concat".to_string(),
                    suggestion: Some("Consider using format!() or String::push_str()".to_string()),
                    fix: None, // Complex refactoring
                });
            }

            // Check for clone() in loops
            if text.contains("for ") && text.contains(".clone()") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    category: DiagnosticCategory::Performance,
                    message: "Cloning inside a loop can be expensive".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "clone-in-loop".to_string(),
                    suggestion: Some("Consider borrowing instead of cloning".to_string()),
                    fix: None, // Context-dependent
                });
            }
        }

        diagnostics
    }

    /// Check security issues (similar to gosec)
    pub(super) fn check_security(
        &mut self,
        files: &[SourceFile],
        _config: &LintConfig,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for file in files {
            let uri = file.uri(self).clone();
            let text = file.text(self);

            // Check for unsafe blocks
            if text.contains("unsafe {") || text.contains("unsafe{") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Warning,
                    category: DiagnosticCategory::Security,
                    message: "Unsafe block detected - requires careful review".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "unsafe-block".to_string(),
                    suggestion: Some(
                        "Ensure all unsafe operations are properly documented and justified"
                            .to_string(),
                    ),
                    fix: None, // Manual review required
                });
            }

            // Check for hardcoded credentials
            let sensitive_patterns = ["password", "secret", "api_key", "token"];
            for pattern in &sensitive_patterns {
                if text.to_lowercase().contains(&format!("\"{}\"", pattern))
                    || text.to_lowercase().contains(&format!("'{}'", pattern))
                {
                    diagnostics.push(Diagnostic {
                        severity: DiagnosticSeverity::Error,
                        category: DiagnosticCategory::Security,
                        message: format!("Potential hardcoded sensitive data: '{}'", pattern),
                        location: tower_lsp::lsp_types::Location {
                            uri: uri.clone(),
                            range: tower_lsp::lsp_types::Range::default(),
                        },
                        rule: "hardcoded-secret".to_string(),
                        suggestion: Some(
                            "Use environment variables or secure configuration".to_string(),
                        ),
                        fix: None, // Requires manual intervention
                    });
                }
            }

            // Check for SQL query concatenation
            if text.contains("\"SELECT ") && text.contains(" + ") {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Error,
                    category: DiagnosticCategory::Security,
                    message: "Potential SQL injection vulnerability".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "sql-injection".to_string(),
                    suggestion: Some(
                        "Use parameterized queries or prepared statements".to_string(),
                    ),
                    fix: None, // Complex refactoring
                });
            }
        }

        diagnostics
    }

    /// Check for circular dependencies (similar to import-cycle)
    fn check_circular_deps(&mut self, files: &[SourceFile]) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let graph = self.build_dependency_graph(files);

        if graph.has_circular_dependencies() {
            // For now, just report that cycles exist
            // A full implementation would extract the actual cycle paths
            for file_uri in &graph.files {
                diagnostics.push(Diagnostic {
                    severity: DiagnosticSeverity::Error,
                    category: DiagnosticCategory::Dependency,
                    message: "Circular dependency detected in project".to_string(),
                    location: tower_lsp::lsp_types::Location {
                        uri: file_uri.clone(),
                        range: tower_lsp::lsp_types::Range::default(),
                    },
                    rule: "circular-dependency".to_string(),
                    suggestion: Some(
                        "Break the circular dependency by refactoring imports".to_string(),
                    ),
                    fix: None, // Complex refactoring
                });
            }
        }

        diagnostics
    }
}

/// Helper function to capitalize first letter
pub(super) fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}
