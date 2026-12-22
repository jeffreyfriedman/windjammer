//! Code actions: extract function, inline variable, inline function.

use super::diagnostics::TextEdit;
use super::{SourceFile, WindjammerDatabase};

// ============================================================================
// Code Actions & Refactorings
// ============================================================================

/// A code action for refactoring
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    pub kind: CodeActionKind,
    pub edits: Vec<TextEdit>,
    pub is_preferred: bool,
}

/// Types of code actions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeActionKind {
    /// Quick fix for a diagnostic
    QuickFix,
    /// Refactor: Extract function
    RefactorExtract,
    /// Refactor: Inline variable/function
    RefactorInline,
    /// Refactor: Rename
    RefactorRename,
    /// Refactor: Change signature
    RefactorChangeSignature,
    /// Refactor: Move item
    RefactorMove,
}

impl WindjammerDatabase {
    /// Get available code actions for a selection
    ///
    /// Returns code actions that can be applied at the given range.
    pub fn get_code_actions(
        &mut self,
        file: SourceFile,
        range: tower_lsp::lsp_types::Range,
    ) -> Vec<CodeAction> {
        let mut actions = Vec::new();

        // Try to extract function
        if let Some(action) = self.try_extract_function(file, range) {
            actions.push(action);
        }

        // Try to inline variable
        if let Some(action) = self.try_inline_variable(file, range) {
            actions.push(action);
        }

        // Try to inline function
        if let Some(action) = self.try_inline_function(file, range) {
            actions.push(action);
        }

        actions
    }

    /// Try to extract the selected code into a function
    fn try_extract_function(
        &mut self,
        file: SourceFile,
        range: tower_lsp::lsp_types::Range,
    ) -> Option<CodeAction> {
        let text = file.text(self);
        let lines: Vec<&str> = text.lines().collect();

        // Get selected text
        let start_line = range.start.line as usize;
        let end_line = range.end.line as usize;

        if start_line >= lines.len() || end_line >= lines.len() {
            return None;
        }

        // Extract the selected code
        let mut selected_code = String::new();
        for (idx, line) in lines
            .iter()
            .enumerate()
            .skip(start_line)
            .take(end_line - start_line + 1)
        {
            let line_idx = idx;
            if line_idx == start_line && line_idx == end_line {
                // Single line selection
                let start_char = range.start.character as usize;
                let end_char = range.end.character as usize;
                if start_char < line.len() && end_char <= line.len() {
                    selected_code.push_str(&line[start_char..end_char]);
                }
            } else if line_idx == start_line {
                // First line of multi-line selection
                let line = lines[line_idx];
                let start_char = range.start.character as usize;
                if start_char < line.len() {
                    selected_code.push_str(&line[start_char..]);
                    selected_code.push('\n');
                }
            } else if line_idx == end_line {
                // Last line of multi-line selection
                let line = lines[line_idx];
                let end_char = range.end.character as usize;
                if end_char <= line.len() {
                    selected_code.push_str(&line[..end_char]);
                }
            } else {
                // Middle lines
                selected_code.push_str(lines[line_idx]);
                selected_code.push('\n');
            }
        }

        if selected_code.trim().is_empty() {
            return None;
        }

        // Generate the extracted function
        let function_name = "extracted_function";
        let extracted_function = format!(
            "fn {}() {{\n    {}\n}}\n\n",
            function_name,
            selected_code.trim()
        );

        // Create edits
        let mut edits = Vec::new();

        // 1. Replace selection with function call
        edits.push(TextEdit {
            range,
            new_text: format!("{}()", function_name),
        });

        // 2. Insert function above current function
        // Find the start of the current function
        let insert_line = start_line.saturating_sub(1);
        edits.push(TextEdit {
            range: tower_lsp::lsp_types::Range {
                start: tower_lsp::lsp_types::Position {
                    line: insert_line as u32,
                    character: 0,
                },
                end: tower_lsp::lsp_types::Position {
                    line: insert_line as u32,
                    character: 0,
                },
            },
            new_text: extracted_function,
        });

        Some(CodeAction {
            title: "Extract function".to_string(),
            kind: CodeActionKind::RefactorExtract,
            edits,
            is_preferred: true,
        })
    }

    /// Try to inline a variable at the cursor
    fn try_inline_variable(
        &mut self,
        _file: SourceFile,
        _range: tower_lsp::lsp_types::Range,
    ) -> Option<CodeAction> {
        // TODO: Implement variable inlining
        // This requires:
        // 1. Identify the variable at the cursor
        // 2. Find all uses of the variable
        // 3. Replace uses with the variable's value
        None
    }

    /// Try to inline a function at the cursor
    fn try_inline_function(
        &mut self,
        _file: SourceFile,
        _range: tower_lsp::lsp_types::Range,
    ) -> Option<CodeAction> {
        // TODO: Implement function inlining
        // This requires:
        // 1. Identify the function call at the cursor
        // 2. Get the function body
        // 3. Replace call with inlined body
        None
    }
}
