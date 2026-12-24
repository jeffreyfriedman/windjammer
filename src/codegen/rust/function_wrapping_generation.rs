//! Function generation: decorator wrapping (`@timeout`, `@bench`, `@requires`, etc.)

use crate::analyzer::*;
use crate::parser::*;

use super::CodeGenerator;

impl<'ast> CodeGenerator<'ast> {
    /// Check if function has decorators that need to wrap the function body
    pub(super) fn has_wrapping_decorator(&self, func: &FunctionDecl<'ast>) -> bool {
        func.decorators.iter().any(|d| {
            matches!(
                d.kind(),
                Some(
                    DecoratorKind::Timeout
                        | DecoratorKind::Bench
                        | DecoratorKind::Profile
                        | DecoratorKind::Requires
                        | DecoratorKind::Ensures
                        | DecoratorKind::PropertyTest
                        | DecoratorKind::Invariant
                )
            ) || (d.is(DecoratorKind::Test) && !d.arguments.is_empty())
        })
    }

    /// Generate function with decorator wrapping (timeout, bench, requires, ensures, etc.)
    pub(super) fn generate_function_with_wrapping(
        &mut self,
        analyzed: &AnalyzedFunction<'ast>,
    ) -> String {
        let func = &analyzed.decl;
        self.select_ir_function_for(&func.name);
        self.prepare_codegen_environment_for_regular_function(analyzed);
        let mut output = String::new();

        // TDD FIX: Auto-add #[test] attribute for test functions in test files (EARLY CHECK)
        // THE WINDJAMMER WAY: Test files (*_test.wj) should auto-generate test attributes
        // Bug: Tests don't run because #[test] attributes are missing
        // Root Cause: Codegen doesn't detect test files and test functions
        // Fix: Check if filename ends with _test.wj AND function starts with test_
        let filename_str = self.current_wj_file.to_string_lossy();
        let is_test_file = filename_str.ends_with("_test.wj") || filename_str.contains("_test.wj");
        let is_test_function = func.name.starts_with("test_");
        let has_test_decorator = func.decorators.iter().any(|d| d.is(DecoratorKind::Test));
        let has_property_test = func.decorators.iter().any(|d| d.is(DecoratorKind::PropertyTest));

        if is_test_file && is_test_function && !has_test_decorator && !has_property_test {
            output.push_str(&format!("#[{}]\n", self.test_attribute(&func.name)));
        }

        // Generate doc comment if present
        if let Some(doc_comment) = &func.doc_comment {
            for line in doc_comment.lines() {
                output.push_str(&format!("/// {}\n", line.trim()));
            }
        }

        // Check for @async decorator
        let is_async = func.is_async || func.decorators.iter().any(|d| d.is(DecoratorKind::Async));
        if is_async && func.name == "main" {
            output.push_str("#[tokio::main]\n");
        }

        // Generate non-wrapping decorators (like @test, @ignore)
        let decorator_reg = crate::decorator_registry::DecoratorRegistry::new();
        for decorator in &func.decorators {
            if decorator_reg.should_skip_for_backend(&decorator.name, self.target) {
                continue;
            }
            if decorator_reg.is_wrapping_decorator(&decorator.name) {
                continue;
            }
            // Skip @test with arguments (setup/teardown) - handled in body
            if decorator.is(DecoratorKind::Test) && !decorator.arguments.is_empty() {
                continue;
            }

            let rust_attr = if decorator.is(DecoratorKind::Test) { self.test_attribute(&func.name).to_string() } else { self.map_decorator(&decorator.name) };
            if decorator.arguments.is_empty() {
                output.push_str(&format!("#[{}]\n", rust_attr));
            }
        }

        // Add #[test] attribute for @property_test decorated functions
        let has_property_test = func.decorators.iter().any(|d| d.is(DecoratorKind::PropertyTest));
        if has_property_test {
            output.push_str(&format!("#[{}]\n", self.test_attribute(&func.name)));
        }

        // PHASE 1: Suppress Clippy warnings for &String parameters
        // We use &String (not &str) for correctness with Vec<String>, but Clippy warns
        // Phase 2 will optimize to &str when safe
        let has_borrowed_string_param = self
            .get_all_param_ownership(analyzed)
            .iter()
            .any(|(_, ownership)| matches!(ownership, OwnershipMode::Borrowed))
            && func.parameters.iter().enumerate().any(|(idx, param)| {
                let inferred_type = analyzed
                    .inferred_param_types
                    .get(idx)
                    .unwrap_or(&param.type_);
                matches!(inferred_type, Type::String)
                    || matches!(inferred_type, Type::Custom(ref name) if name == "string")
            });

        if has_borrowed_string_param {
            output.push_str("#[allow(clippy::ptr_arg)]\n");
        }

        // Function signature
        let has_export = func.decorators.iter().any(|d| d.is(DecoratorKind::Export));
        if !self.in_trait_impl
            && (func.is_pub || self.in_wasm_bindgen_impl || self.is_module || has_export)
        {
            output.push_str("pub ");
        }

        if is_async {
            output.push_str("async ");
        }

        output.push_str("fn ");
        output.push_str(&func.name);

        // TDD FIX: Preserve generic type parameters in wrapping path (e.g. @test, @timeout)
        // Bug: E0425 - "cannot find type 'T' in this scope" when generic fn has decorators
        if !func.type_params.is_empty() {
            output.push('<');
            output.push_str(&self.format_type_params(&func.type_params));
            output.push('>');
        }

        output.push('(');

        // For @property_test, remove parameters (they become generators)
        let has_property_test = func.decorators.iter().any(|d| d.is(DecoratorKind::PropertyTest));

        // For @test(setup/teardown), remove parameters (they come from setup)
        let has_setup_teardown = func
            .decorators
            .iter()
            .any(|d| d.is(DecoratorKind::Test) && !d.arguments.is_empty());

        if !has_property_test && !has_setup_teardown {
            // Reuse the same self-aware parameter lowering as regular functions.
            // @profile / @timeout / @bench must not emit `mut self: Self` for impl methods.
            let mut params = Vec::new();
            self.extend_implicit_self_parameters(analyzed, func, &mut params);
            let unused_params = self.compute_unused_formal_parameter_names(func);
            self.refresh_unused_let_bindings_for_function_body(&func.body);
            params.extend(self.collect_formal_parameter_strings(
                analyzed,
                func,
                false,
                &unused_params,
            ));
            output.push_str(&params.join(", "));
        }

        output.push(')');

        // Return type (not for @property_test or @test(setup/teardown))
        if !has_property_test && !has_setup_teardown {
            if let Some(return_type) = &func.return_type {
                output.push_str(" -> ");
                output.push_str(&self.type_to_rust(return_type));
            }
        }

        output.push_str(" {\n");
        output.push_str(&self.idiom.function_scope_imports);
        self.indent_level += 1;

        // Generate wrapped body
        output.push_str(&self.generate_wrapped_function_body(analyzed));

        self.indent_level -= 1;
        output.push_str("}\n\n");

        self.local_variable_scopes.pop();

        output
    }

    /// Generate function body with decorator wrapping
    pub(super) fn generate_wrapped_function_body(
        &mut self,
        analyzed: &AnalyzedFunction<'ast>,
    ) -> String {
        let func = &analyzed.decl;
        let mut output = String::new();

        // Collect decorators
        let timeout_decorator = func.decorators.iter().find(|d| d.is(DecoratorKind::Timeout));
        let bench_decorator = func.decorators.iter().find(|d| d.is(DecoratorKind::Bench));
        let requires_decorators: Vec<_> = func
            .decorators
            .iter()
            .filter(|d| d.is(DecoratorKind::Requires))
            .collect();
        let ensures_decorators: Vec<_> = func
            .decorators
            .iter()
            .filter(|d| d.is(DecoratorKind::Ensures))
            .collect();
        let invariant_decorators: Vec<_> = func
            .decorators
            .iter()
            .filter(|d| d.is(DecoratorKind::Invariant))
            .collect();
        let property_test_decorator = func.decorators.iter().find(|d| d.is(DecoratorKind::PropertyTest));
        let test_decorator = func
            .decorators
            .iter()
            .find(|d| d.is(DecoratorKind::Test) && !d.arguments.is_empty());
        let profile_decorator = func.decorators.iter().find(|d| d.is(DecoratorKind::Profile));
        let needs_profile = profile_decorator.is_some();

        // Handle @property_test
        if let Some(prop_decorator) = property_test_decorator {
            let iterations = if let Some((_, expr)) = prop_decorator.arguments.first() {
                self.generate_expression_immut(expr)
            } else {
                "100".to_string()
            };

            output.push_str(&self.indent());
            output.push_str(&format!(
                "property_test_with_gen{}({},\n",
                func.parameters.len(),
                iterations
            ));
            self.indent_level += 1;

            // Generate generators for each parameter
            for param in &func.parameters {
                output.push_str(&self.indent());
                output.push_str(&format!(
                    "|| rand::random::<{}>(),\n",
                    self.type_to_rust(&param.type_)
                ));
            }

            // Generate test closure with typed parameters
            output.push_str(&self.indent());
            output.push('|');
            let param_with_types: Vec<String> = func
                .parameters
                .iter()
                .map(|p| format!("{}: {}", p.name, self.type_to_rust(&p.type_)))
                .collect();
            output.push_str(&param_with_types.join(", "));
            output.push_str("| {\n");
            self.indent_level += 1;

            // Generate body
            for stmt in &func.body {
                output.push_str(&self.generate_statement(stmt));
            }

            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str("}\n");
            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str(");\n");

            return output;
        }

        // Handle @test(setup=fn, teardown=fn)
        if let Some(test_dec) = test_decorator {
            let mut setup_fn = None;
            let mut teardown_fn = None;

            for (key, expr) in &test_dec.arguments {
                if key == "setup" {
                    setup_fn = Some(self.generate_expression_immut(expr));
                } else if key == "teardown" {
                    teardown_fn = Some(self.generate_expression_immut(expr));
                }
            }

            output.push_str(&self.indent());
            output.push_str("with_setup_teardown(\n");
            self.indent_level += 1;

            output.push_str(&self.indent());
            output.push_str(&format!(
                "{},\n",
                setup_fn.unwrap_or_else(|| "|| ()".to_string())
            ));
            output.push_str(&self.indent());
            output.push_str(&format!(
                "{},\n",
                teardown_fn.unwrap_or_else(|| "|_| ()".to_string())
            ));

            output.push_str(&self.indent());
            output.push('|');
            if !func.parameters.is_empty() {
                output.push_str(&func.parameters[0].name);
            } else {
                output.push_str("_resource");
            }
            output.push_str("| {\n");
            self.indent_level += 1;

            // Generate body
            for stmt in &func.body {
                output.push_str(&self.generate_statement(stmt));
            }

            // Return the resource
            output.push_str(&self.indent());
            if !func.parameters.is_empty() {
                output.push_str(&func.parameters[0].name);
            } else {
                output.push_str("_resource");
            }
            output.push('\n');

            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str("}\n");
            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str(");\n");

            return output;
        }

        // Start with timeout wrapper if present
        let needs_timeout = timeout_decorator.is_some();
        if needs_timeout {
            let timeout_ms = if let Some((_, expr)) = timeout_decorator.unwrap().arguments.first() {
                self.generate_expression_immut(expr)
            } else {
                "1000".to_string()
            };

            output.push_str(&self.indent());
            output.push_str(&format!(
                "windjammer_runtime::timeout::with_timeout(std::time::Duration::from_millis({}), || {{\n",
                timeout_ms
            ));
            self.indent_level += 1;
        }

        // Start with bench wrapper if present
        let needs_bench = bench_decorator.is_some();
        if needs_bench {
            output.push_str(&self.indent());
            output.push_str("let _bench_result = windjammer_runtime::bench::bench(|| {\n");
            self.indent_level += 1;
        }
        self.push_capability_install(func, &mut output);
        // Tracy zone (CPU): innermost around timed work so @timeout / @bench wrappers are excluded
        if needs_profile {
            let zone_expr = if let Some(dec) = profile_decorator {
                self.profile_decorator_static_name_expr(dec)
            } else {
                "\"unnamed\"".to_string()
            };
            output.push_str(&self.indent());
            output.push_str(&format!(
                "let _wj_profile_zone = windjammer_runtime::profiling::tracy_zone({});\n",
                zone_expr
            ));
        }

        // Add @requires checks (preconditions)
        for req_decorator in requires_decorators {
            if let Some((_, expr)) = req_decorator.arguments.first() {
                let condition = self.generate_contract_condition(expr);
                output.push_str(&self.indent());
                output.push_str(&format!(
                    "windjammer_runtime::test::requires({}, \"{}\");\n",
                    condition,
                    contract_description(&condition)
                ));
            }
        }

        // If we have @ensures, wrap body in a block and capture result
        let needs_ensures = !ensures_decorators.is_empty();

        // THE WINDJAMMER WAY: Clone owned parameters that are referenced in @ensures
        // This prevents E0382 errors when parameters are moved in the function body
        if needs_ensures {
            // Collect parameter names referenced in @ensures conditions
            let mut params_in_ensures = std::collections::HashSet::new();
            for ens_decorator in &ensures_decorators {
                if let Some((_, expr)) = ens_decorator.arguments.first() {
                    let condition = self.generate_contract_condition(expr);
                    // Parameters read by the condition (whole identifiers, not substrings or fields)
                    for param in func.parameters.iter().filter(|p| p.name != "self") {
                        if replace_ident(&condition, &param.name, "").is_some() {
                            params_in_ensures.insert(param.name.clone());
                        }
                    }
                }
            }

            // Preserve @ensures access for parameters moved in the function body.
            for param in func.parameters.iter().filter(|p| p.name != "self") {
                if params_in_ensures.contains(&param.name) {
                    let ownership_val = self
                        .get_param_ownership(&param.name, analyzed)
                        .unwrap_or(crate::analyzer::OwnershipMode::Owned);
                    let ownership = &ownership_val;

                    output.push_str(&self.indent());
                    // Entry snapshot. A borrowed `string`/`&str` becomes an owned `String`;
                    // every other type (Vec, struct, ...) is cloned, which needs `Clone` only
                    // where the parameter is actually named in an @ensures.
                    let borrowed = matches!(
                        ownership,
                        crate::analyzer::OwnershipMode::Borrowed
                            | crate::analyzer::OwnershipMode::MutBorrowed
                    );
                    let ty = analyzed
                        .inferred_param_types
                        .get(func.parameters.iter().position(|p| p.name == param.name).unwrap_or(0))
                        .unwrap_or(&param.type_);
                    let is_text = matches!(ty, Type::String)
                        || matches!(ty, Type::Custom(name) if name == "string")
                        || matches!(ty, Type::Reference(inner) | Type::MutableReference(inner)
                            if matches!(&**inner, Type::String)
                                || matches!(&**inner, Type::Custom(name) if name == "string"));
                    let method = if borrowed && is_text { "to_string" } else { "clone" };
                    output.push_str(&format!(
                        "let __{}__for_ensures = {}.{}();\n",
                        param.name, param.name, method
                    ));
                }
            }

            // The body runs inside a closure (or async block) so that EVERY exit path
            // (`return`, `?`, the tail value) produces one value that is checked once.
            let ret = func.return_type.as_ref().map(|t| self.type_to_rust(t));
            let is_async =
                func.is_async || func.decorators.iter().any(|d| d.is(DecoratorKind::Async));
            output.push_str(&self.indent());
            output.push_str("#[allow(clippy::redundant_closure_call)]\n");
            output.push_str(&self.indent());
            match (is_async, &ret) {
                (true, Some(r)) => output.push_str(&format!("let __result: {} = (async {{\n", r)),
                (true, None) => output.push_str("let __result = (async {\n"),
                (false, Some(r)) => output.push_str(&format!("let __result = (|| -> {} {{\n", r)),
                (false, None) => output.push_str("let __result = (|| {\n"),
            }
            self.indent_level += 1;
        }

        // Generate function body
        // THE WINDJAMMER WAY: Treat last expression specially (no semicolon for return value)
        // TDD FIX: Also convert explicit `return expr` to implicit return when last statement
        let body_len = func.body.len();
        for (i, stmt) in func.body.iter().enumerate() {
            let is_last = i == body_len - 1;

            // If this is the last statement, use implicit return (suppress `return` keyword)
            if is_last
                && matches!(
                    stmt,
                    Statement::Expression { .. } | Statement::Return { .. }
                )
            {
                match stmt {
                    Statement::Expression { expr, .. } => {
                        output.push_str(&self.indent());
                        output.push_str(&self.generate_expression(expr));
                        output.push('\n');
                    }
                    Statement::Return {
                        value: Some(expr), ..
                    } => {
                        // TDD FIX: Convert explicit `return expr` to implicit return
                        // Generates idiomatic Rust without Clippy warnings
                        output.push_str(&self.indent());
                        output.push_str(&self.generate_expression(expr));
                        output.push('\n');
                    }
                    Statement::Return { value: None, .. } => {
                        // Void return as last statement — omit entirely (function returns () implicitly)
                    }
                    _ => unreachable!(),
                }
            } else {
                // Not last statement — generate normally (early returns keep `return` keyword)
                output.push_str(&self.generate_statement(stmt));
            }
        }

        // Add @invariant checks (after function body)
        for inv_decorator in &invariant_decorators {
            if let Some((_, expr)) = inv_decorator.arguments.first() {
                let condition = self.generate_expression_immut(expr);
                output.push_str(&self.indent());
                output.push_str(&format!(
                    "windjammer_runtime::test::invariant({}, \"{}\");\n",
                    condition, condition
                ));
            }
        }

        // Close @ensures block and add checks
        if needs_ensures {
            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str(if func.is_async || func.decorators.iter().any(|d| d.is(DecoratorKind::Async)) {
                "}).await;\n"
            } else {
                "})();\n"
            });

            for ens_decorator in ensures_decorators {
                if let Some((_, expr)) = ens_decorator.arguments.first() {
                    let mut condition = self.generate_contract_condition(expr);
                    // `result` is the value of the body (whatever exit path produced it)
                    if let Some(c) = replace_ident(&condition, "result", "__result") {
                        condition = c;
                    }
                    // Parameters read the entry snapshot; `self` is never snapshotted (it is the exit state, as in the interpreter).
                    for param in func.parameters.iter().filter(|p| p.name != "self") {
                        if let Some(c) = replace_ident(
                            &condition,
                            &param.name,
                            &format!("__{}__for_ensures", param.name),
                        ) {
                            condition = c;
                        }
                    }

                    output.push_str(&self.indent());
                    output.push_str(&format!(
                        "windjammer_runtime::test::ensures({}, \"{}\");\n",
                        condition,
                        contract_description(&condition)
                    ));
                }
            }

            output.push_str(&self.indent());
            output.push_str("__result\n");
        }

        // Close bench wrapper
        if needs_bench {
            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str("});\n");
            output.push_str(&self.indent());
            output.push_str("println!(\"Benchmark: {:?}\", _bench_result);\n");
        }

        // Close timeout wrapper
        if needs_timeout {
            self.indent_level -= 1;
            output.push_str(&self.indent());
            output.push_str("}).unwrap();\n");
        }

        output
    }

    /// First argument to `@profile("…")` as a Rust `&'static str` expression.
    fn profile_decorator_static_name_expr(&mut self, dec: &Decorator<'ast>) -> String {
        if let Some((_, expr)) = dec.arguments.first() {
            self.generate_expression_immut(expr)
        } else {
            "\"unnamed\"".to_string()
        }
    }
}

/// Rust source for a `@requires` / `@ensures` condition. Uses the full expression generator (the
/// immutable fallback turns ranges and closures into constants).
impl<'ast> CodeGenerator<'ast> {
    fn generate_contract_condition(&mut self, expr: &Expression<'ast>) -> String {
        self.generate_expression(expr)
    }
}

/// The condition as a panic-message string: escaped so quotes and backslashes stay valid Rust.
fn contract_description(condition: &str) -> String {
    condition.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Replace every whole identifier `name` in `code` with `to`, skipping string literals, field
/// accesses (`.name`) and longer identifiers. `None` when `name` does not occur.
fn replace_ident(code: &str, name: &str, to: &str) -> Option<String> {
    let chars: Vec<char> = code.chars().collect();
    let target: Vec<char> = name.chars().collect();
    let is_id = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(code.len());
    let mut found = false;
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        let end = i + target.len();
        let before_ok = i == 0 || !(is_id(chars[i - 1]) || chars[i - 1] == '.');
        let after_ok = end >= chars.len() || !is_id(chars[end]);
        if !target.is_empty() && end <= chars.len() && chars[i..end] == target[..] && before_ok && after_ok {
            out.push_str(to);
            found = true;
            i = end;
        } else {
            out.push(c);
            i += 1;
        }
    }
    found.then_some(out)
}
