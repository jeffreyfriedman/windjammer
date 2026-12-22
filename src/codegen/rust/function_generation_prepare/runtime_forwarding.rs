//! Forwards to runtime std and cross-module callees: AsRef<str> runtime formals and wj-owned/Rust-borrowed arguments.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

impl<'ast> CodeGenerator<'ast> {
    pub(in crate::codegen::rust) fn count_non_self_params(&self, func: &FunctionDecl<'ast>) -> usize {
        func.parameters.iter().filter(|p| p.name != "self").count()
    }


    /// Single-parameter helper that only forwards its arg to callees (e.g. `apply_patch_delete`).
    pub(in crate::codegen::rust) fn param_is_single_arg_call_only_delegate(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        param.name != "self"
            && self.count_non_self_params(func) == 1
            && self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func)
    }


    /// Single-arg forward on `self` / `self.field` — keep owned unless pure delegate to borrow.
    pub(in crate::codegen::rust) fn param_single_arg_owned_self_or_field_forward(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_is_single_arg_call_only_delegate(param, func) {
            return false;
        }
        if self.is_type_copy(&param.type_)
            || crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
        {
            return false;
        }
        if !self.param_passed_to_self_or_field_receiver_method_arg(
            func.body.as_slice(),
            &param.name,
            func,
        ) {
            return false;
        }
        if self.func_is_pure_forwarding_delegate(func) {
            return self.param_passed_to_owned_non_copy_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            );
        }
        true
    }


    pub(in crate::codegen::rust) fn param_type_is_vec_container(ty: &Type) -> bool {
        crate::type_classification::type_is_vec_container(ty)
    }


    /// Owned containers that must not demote when they only forward into an owned callee.
    pub(in crate::codegen::rust) fn param_type_is_owned_forward_container(ty: &Type) -> bool {
        Self::param_type_is_vec_container(ty)
            || crate::codegen::rust::stdlib_method_traits::is_map_type(ty)
            || crate::codegen::rust::stdlib_method_traits::is_set_type(ty)
    }


    /// `Vec<u8>` / `Vec<uint8>` — FFI/WAL byte buffers may emit `&Vec` + clone at store sites.
    pub(in crate::codegen::rust) fn param_type_is_byte_vec(ty: &Type) -> bool {
        let elem_is_u8 = |inner: &Type| {
            matches!(
                inner,
                Type::Custom(n) if n == "u8" || n == "uint8" || n == "byte"
            )
        };
        match ty {
            Type::Vec(inner) => elem_is_u8(inner),
            Type::Parameterized(name, args) if name == "Vec" => {
                args.first().is_some_and(elem_is_u8)
            }
            _ => false,
        }
    }


    /// True when every use of `param_name` is forwarding into a runtime AsRef module
    /// (`db`, `env`, `fs`, `strings`, …). Historically those kept owned WJ `string`
    /// formals and borrowed only at the call site.
    pub(in crate::codegen::rust) fn param_only_forwarded_to_asref_str_runtime(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
    ) -> bool {
        let mut saw_forward = false;
        for stmt in body {
            if !self.statement_param_only_asref_runtime_forward(stmt, param_name, &mut saw_forward)
            {
                return false;
            }
        }
        saw_forward
    }


    /// Runtime AsRef\<str\> forwards (`strings::`, `db::`, …) keep owned WJ `string`
    /// formals + call-site borrow. AsRef\<Path\> forwards (`fs::`) demote the formal so
    /// callers can reuse the path (`write → load → remove`) without clones.
    pub(in crate::codegen::rust) fn param_asref_runtime_forces_owned_formal(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        // Impl/trait methods (`load(path)` → `strings::len`) demote readonly `string` to
        // `&str` so multipass callers with demoted formals pass by borrow (owned-string gate).
        if func.parent_type.is_some() {
            return false;
        }
        if self.param_only_forwards_to_path_asref_callees(body, param_name, func) {
            return false;
        }
        if self.param_only_forwarded_to_asref_str_runtime(body, param_name) {
            return true;
        }
        // `strings::is_empty(path)` + `path.len()` (or `==` + `starts_with`)
        // still keep owned `String` formals — mixed readonly use must not demote.
        let mut has_asref_forward = false;
        self.for_each_param_call_argument_site(body, param_name, func, &mut |sig, arg_idx| {
            // Formatting sinks (`io::println("{}", s)`) are runtime modules whose
            // declared slot is the format string. A later Display arg is not an
            // AsRef<&str> parameter — do not pin the formal to owned `String`.
            if self.arg_is_runtime_asref_text_param(sig, arg_idx) {
                has_asref_forward = true;
            }
        });
        if !has_asref_forward {
            for stmt in body {
                self.statement_has_runtime_std_forward_of_param(
                    stmt,
                    param_name,
                    &mut has_asref_forward,
                );
                if has_asref_forward {
                    break;
                }
            }
        }
        has_asref_forward && self.param_has_readonly_expression_use(body, param_name)
    }


    pub(super) fn callee_signature_is_asref_str_runtime(
        &self,
        sig: &crate::analyzer::FunctionSignature,
    ) -> bool {
        crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(sig.name.as_str())
    }


    /// True when call-site `arg_idx` lands on a declared borrowed text parameter of a
    /// runtime AsRef module (`strings::is_empty`, `db::connect`). Format varargs past
    /// `io::println`'s `&str` format slot are not that contract.
    fn arg_is_runtime_asref_text_param(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_idx: usize,
    ) -> bool {
        if !self.callee_signature_is_asref_str_runtime(sig) {
            return false;
        }
        let pidx = sig.arg_param_index(arg_idx);
        // Past the declared parameter list: format varargs (`println("{}", s)`),
        // not the `&str` format slot.
        if !matches!(
            sig.param_ownership.get(pidx),
            Some(
                crate::analyzer::OwnershipMode::Borrowed
                    | crate::analyzer::OwnershipMode::MutBorrowed
            )
        ) {
            return false;
        }
        match sig.param_types.get(pidx) {
            Some(ty) => {
                crate::ir::formal_predicates::is_windjammer_text_type(ty)
                    || crate::ir::formal_predicates::param_is_rust_str_ref(ty)
                    || crate::ir::formal_predicates::param_is_rust_string_ref(ty)
            }
            // Scanned AsRef helpers sometimes record Borrowed with no param type.
            None => true,
        }
    }


    fn statement_has_runtime_std_forward_of_param(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        found: &mut bool,
    ) {
        if *found {
            return;
        }
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => {
                self.expression_has_runtime_std_forward_of_param(expr, param_name, found);
            }
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_has_runtime_std_forward_of_param(value, param_name, found);
                if let Some(b) = else_block {
                    for s in b {
                        self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                        if *found {
                            return;
                        }
                    }
                }
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_has_runtime_std_forward_of_param(condition, param_name, found);
                for s in then_block {
                    self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                    if *found {
                        return;
                    }
                }
                if let Some(b) = else_block {
                    for s in b {
                        self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                        if *found {
                            return;
                        }
                    }
                }
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_has_runtime_std_forward_of_param(condition, param_name, found);
                for s in body {
                    self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            Statement::For { body, iterable, .. } => {
                self.expression_has_runtime_std_forward_of_param(iterable, param_name, found);
                for s in body {
                    self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            Statement::Match { value, arms, .. } => {
                self.expression_has_runtime_std_forward_of_param(value, param_name, found);
                for arm in arms {
                    self.expression_has_runtime_std_forward_of_param(arm.body, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            Statement::Assignment { value, .. } => {
                self.expression_has_runtime_std_forward_of_param(value, param_name, found);
            }
            _ => {}
        }
    }


    fn expression_has_runtime_std_forward_of_param(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        found: &mut bool,
    ) {
        if *found {
            return;
        }
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let forwards_param = arguments.iter().any(|(_, arg)| {
                    matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        || Self::expr_is_field_or_index_of_param(arg, param_name)
                });
                if forwards_param && self.call_expr_is_runtime_std_forward(function) {
                    *found = true;
                    return;
                }
                self.expression_has_runtime_std_forward_of_param(function, param_name, found);
                for (_, arg) in arguments {
                    self.expression_has_runtime_std_forward_of_param(arg, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_has_runtime_std_forward_of_param(object, param_name, found);
                for (_, arg) in arguments {
                    self.expression_has_runtime_std_forward_of_param(arg, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            Expression::Unary { operand, .. } => {
                self.expression_has_runtime_std_forward_of_param(operand, param_name, found);
            }
            Expression::Binary { left, right, .. } => {
                self.expression_has_runtime_std_forward_of_param(left, param_name, found);
                self.expression_has_runtime_std_forward_of_param(right, param_name, found);
            }
            Expression::Block { statements, .. } => {
                for s in statements {
                    self.statement_has_runtime_std_forward_of_param(s, param_name, found);
                    if *found {
                        return;
                    }
                }
            }
            _ => {}
        }
    }


    /// Runtime WJ-owned / Rust-borrowed forwards (`from_chars(parts: Vec<char>)` → `&[char]`)
    // keep owned container formals + call-site borrow.
    ///
    /// Bare Custom (`Value` → `&Value`) does **not** force owned — those demote via
    /// borrow-delegation so loop reuse can pass `&overlay` (P3.669).
    pub(in crate::codegen::rust) fn param_runtime_wj_owned_rust_borrowed_forces_owned_formal(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_forwarded_to_runtime_wj_owned_rust_borrowed(body, param_name, func) {
            return false;
        }
        let Some(param) = func.parameters.iter().find(|p| p.name == param_name) else {
            return false;
        };
        Self::param_type_is_vec_container(&param.type_)
            || Self::param_type_is_owned_forward_container(&param.type_)
    }


    /// P3.669: pure forwarder of Custom into same-type shared ref must demote
    /// (`fn take_field(value: Value) { json.get(value, key) }` → `value: &Value`).
    pub(in crate::codegen::rust) fn param_pure_custom_same_type_shared_ref_should_demote(
        &self,
        param: &crate::parser::Parameter,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        let Type::Custom(custom_name) = &param.type_ else {
            return false;
        };
        if self.is_type_copy(&param.type_)
            || crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
            || Self::param_type_is_vec_container(&param.type_)
            || Self::param_type_is_owned_forward_container(&param.type_)
        {
            return false;
        }
        // Prefer pure-forward detection; also accept single-expr bodies that only
        // forward this param into call args (parser may wrap return differently).
        let pure = self.func_is_pure_forwarding_delegate(func);
        let only_arg =
            self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func);
        if !pure && !(only_arg && func.body.len() == 1) {
            return false;
        }
        if !only_arg {
            return false;
        }
        let mut saw_site = false;
        let mut all_same_custom_shared_ref = true;
        let custom_name = custom_name.as_str();
        {
            let mut visit = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
                saw_site = true;
                let pidx = sig.arg_param_index(arg_index);
                let bare = sig
                    .formal_param_type(pidx)
                    .or_else(|| sig.param_types.get(pidx))
                    .map(|t| match t {
                        Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                        other => other,
                    });
                let same_custom = bare.is_some_and(|t| {
                    matches!(t, Type::Custom(n) if Self::custom_type_names_match(n, custom_name))
                });
                // Honor runtime-std baseline even when multipass layers a WJ Owned stub
                // over `json::get` / peers (same oracle as call-site `&` emission).
                let shared_ref = crate::ir::emission_contract::callee_emits_shared_rust_ref_param(
                    sig, pidx,
                ) || sig.param_types.get(pidx).is_some_and(|t| {
                    matches!(t, Type::Reference(_))
                }) || matches!(
                    sig.param_ownership.get(pidx),
                    Some(crate::analyzer::OwnershipMode::Borrowed)
                ) || crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
                    &self.signature_registry,
                    &sig.name,
                    Some(sig),
                    arg_index,
                );
                if !(same_custom && shared_ref) {
                    all_same_custom_shared_ref = false;
                }
            };
            self.for_each_param_call_argument_site(
                func.body.as_slice(),
                &param.name,
                func,
                &mut visit,
            );
        }
        if saw_site && all_same_custom_shared_ref {
            return true;
        }
        // Multipass may not resolve `json.get` formals during first emit of a
        // library module — still demote when every forward is a borrowing callee
        // and nothing consumes the param owned (P3.669 codec_json_merge_overlay).
        self.param_passed_to_borrowing_callee(func.body.as_slice(), &param.name, func)
            && !self.param_passes_to_wj_owned_sibling_call(func.body.as_slice(), &param.name, func)
            && !self.param_passed_to_owned_non_copy_method_arg(
                func.body.as_slice(),
                &param.name,
                func,
            )
            && !self.param_only_forwards_to_emitted_owned_callees(
                func.body.as_slice(),
                &param.name,
                func,
            )
    }


    fn custom_type_names_match(a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let simple_a = a.rsplit("::").next().unwrap_or(a);
        let simple_b = b.rsplit("::").next().unwrap_or(b);
        simple_a == simple_b
    }


    /// Cross-module shared-ref callees (`graph_vertex_i64_get(map: &GraphVertexI64Map)`) keep
    // the outer owned Custom formal; borrow only at the call site.
    pub(in crate::codegen::rust) fn param_cross_module_borrowed_callee_keeps_owned_formal(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        let mut saw_site = false;
        let mut all_shared_ref_callees = true;
        {
            let mut visit_sig = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
                saw_site = true;
                // Qualified impl methods must not fall through to bare-name homonym checks
                // (`DialogueCondition::is_met` → false cross-module, not `system::is_met`).
                let cross_module =
                    if let Some((type_name, method_name)) = sig.name.rsplit_once("::") {
                        if self
                            .lookup_method_signature(type_name, method_name)
                            .is_some()
                        {
                            false
                        } else {
                            self.callee_is_cross_module_free_fn(&sig.name)
                        }
                    } else {
                        let simple = sig.name.rsplit("::").next().unwrap_or(&sig.name);
                        self.callee_is_cross_module_free_fn(&sig.name)
                            || (simple != sig.name && self.callee_is_cross_module_free_fn(simple))
                    };
                if !cross_module {
                    all_shared_ref_callees = false;
                    return;
                }
                let simple = sig.name.rsplit("::").next().unwrap_or(&sig.name);
                let expects_borrow = self.free_call_arg_expects_borrow(&sig.name, arg_index)
                    || (simple != sig.name && self.free_call_arg_expects_borrow(simple, arg_index));
                if !expects_borrow {
                    all_shared_ref_callees = false;
                }
            };
            self.for_each_param_call_argument_site(body, param_name, func, &mut visit_sig);
        }
        if !saw_site {
            if let Some((callee, arg_index)) =
                self.forward_call_target_for_param(body, param_name, func)
            {
                saw_site = true;
                if !self.callee_is_cross_module_free_fn(&callee)
                    || !self.free_call_arg_expects_borrow(&callee, arg_index)
                {
                    all_shared_ref_callees = false;
                }
            }
        }
        saw_site && all_shared_ref_callees
    }


    /// True when `callee` is a free function defined outside the current `.wj` module stem.
    fn callee_is_cross_module_free_fn(&self, callee: &str) -> bool {
        let current = self
            .current_wj_file
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if let Some((module, suffix)) = callee.rsplit_once("::") {
            // Qualified impl methods (`DialogueCondition::is_met`) are not module paths —
            // `callee_is_cross_module_free_fn` must not treat the type prefix as a file stem.
            if self.lookup_method_signature(module, suffix).is_some() {
                return false;
            }
            return module != current;
        }
        // Bare name: same-module only when `{current}::{callee}` was codegen-refreshed
        // in this file. Import/analysis stubs must not beat cross-module borrow.
        let local_qualified = format!("{current}::{callee}");
        let same_module = self
            .get_signature_with_global(&local_qualified)
            .or_else(|| self.signature_registry.get_signature(&local_qualified))
            .is_some_and(|sig| sig.emitted_rust_ref_params.is_some());
        !same_module
    }


    fn forward_call_target_for_param(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> Option<(String, usize)> {
        for stmt in body {
            if let Some(found) =
                self.expression_forward_call_target_for_param(stmt, param_name, func)
            {
                return Some(found);
            }
        }
        None
    }


    fn expression_forward_call_target_for_param(
        &self,
        stmt: &'ast Statement<'ast>,
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> Option<(String, usize)> {
        let expr = match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => expr,
            _ => return None,
        };
        self.call_expr_forward_target(expr, param_name, func)
    }


    fn call_expr_forward_target(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        _func: &FunctionDecl<'ast>,
    ) -> Option<(String, usize)> {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                        || Self::expr_is_field_or_index_of_param(arg, param_name)
                    {
                        let callee = match &**function {
                            Expression::Identifier { name, .. } => name.clone(),
                            Expression::FieldAccess { object, field, .. } => {
                                if let Expression::Identifier { name, .. } = &**object {
                                    format!("{name}::{field}")
                                } else {
                                    field.clone()
                                }
                            }
                            _ => return None,
                        };
                        return Some((callee, i));
                    }
                }
                None
            }
            _ => None,
        }
    }


    fn param_only_forwarded_to_runtime_wj_owned_rust_borrowed(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        let mut saw_site = false;
        let mut all_runtime_borrow = true;
        let mut visit = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
            saw_site = true;
            // User impl methods with codegen-confirmed `&T` formals are delegation
            // targets, not runtime WJ-owned/Rust-borrow stdlib adapters.
            if let Some((type_name, method_name)) = sig.name.rsplit_once("::") {
                if self
                    .lookup_method_signature(type_name, method_name)
                    .is_some()
                {
                    let pidx = sig.arg_param_index(arg_index);
                    if crate::ir::emission_contract::callee_emits_shared_rust_ref_param(sig, pidx)
                        || (sig
                            .param_types
                            .get(pidx)
                            .is_some_and(|t| matches!(t, Type::Reference(_)))
                            && matches!(
                                sig.param_ownership.get(pidx),
                                Some(
                                    crate::analyzer::OwnershipMode::Borrowed
                                        | crate::analyzer::OwnershipMode::MutBorrowed
                                )
                            ))
                    {
                        all_runtime_borrow = false;
                        return;
                    }
                }
            }
            if !self.callee_arg_is_wj_owned_rust_borrowed(sig, arg_index) {
                all_runtime_borrow = false;
            }
        };
        self.for_each_param_call_argument_site(body, param_name, func, &mut visit);
        saw_site && all_runtime_borrow
    }


    /// WJ owned formal + runtime/scanned Rust borrow (registry + fallback driven).
    fn callee_arg_is_wj_owned_rust_borrowed(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
    ) -> bool {
        if crate::codegen::rust::stdlib_method_traits::runtime_wj_owned_rust_borrowed_param(
            sig, arg_index,
        ) {
            return true;
        }
        let pidx = sig.arg_param_index(arg_index);
        let simple = sig.name.rsplit("::").next().unwrap_or(&sig.name);
        let wj_owned_container = |candidate: &crate::analyzer::FunctionSignature| {
            candidate
                .formal_param_type(pidx)
                .or_else(|| candidate.param_types.get(pidx))
                .is_some_and(|t| {
                    !matches!(t, Type::Reference(_) | Type::MutableReference(_))
                        && !crate::codegen::rust::types::is_windjammer_text_type(t)
                        && (matches!(t, Type::Vec(_))
                            || matches!(t, Type::Parameterized(n, _) if n == "Vec")
                            || matches!(t, Type::Custom(_)))
                })
        };
        let runtime_borrow = |candidate: &crate::analyzer::FunctionSignature| {
            let idx = candidate.arg_param_index(arg_index);
            candidate
                .param_types
                .get(idx)
                .is_some_and(|t| matches!(t, Type::Reference(_)))
                || crate::ir::emission_contract::callee_emits_shared_rust_ref_param(candidate, idx)
        };

        let mut has_wj_owned = !sig.formal_param_types.is_empty() && wj_owned_container(sig);
        let mut has_runtime_borrow = runtime_borrow(sig);

        for reg in [
            self.global_signature_registry.as_deref(),
            Some(&self.signature_registry),
            Some(crate::analyzer::SignatureRegistry::stdlib()),
        ]
        .into_iter()
        .flatten()
        {
            for key in [sig.name.as_str(), simple] {
                if let Some(stub) = reg.get_signature(key) {
                    if !stub.formal_param_types.is_empty() && wj_owned_container(stub) {
                        has_wj_owned = true;
                    }
                    if runtime_borrow(stub) {
                        has_runtime_borrow = true;
                    }
                }
                if let Some(fb) = reg.get_fallback_signature(key) {
                    if runtime_borrow(fb) {
                        has_runtime_borrow = true;
                    }
                    if !fb.formal_param_types.is_empty() && wj_owned_container(fb) {
                        has_wj_owned = true;
                    }
                }
            }
        }
        // Module-qualified runtime std (`strings::from_chars` → `&[char]`).
        if !has_runtime_borrow {
            for key in [sig.name.as_str(), simple] {
                if let Some(scanned) =
                    crate::analyzer::SignatureRegistry::stdlib().get_signature(key)
                {
                    if runtime_borrow(scanned) {
                        has_runtime_borrow = true;
                    }
                }
            }
        }
        has_wj_owned && has_runtime_borrow
    }


    /// True when every forward of `param_name` is into a scanned `AsRef<Path>` formal
    /// (`Reference(Path)` in the signature registry).
    pub(in crate::codegen::rust) fn param_only_forwards_to_path_asref_callees(
        &self,
        body: &[&'ast Statement<'ast>],
        param_name: &str,
        func: &FunctionDecl<'ast>,
    ) -> bool {
        if !self.param_only_used_as_call_argument(body, param_name, func) {
            return false;
        }
        let mut saw_site = false;
        let mut all_path_asref = true;
        let mut visit = |sig: &crate::analyzer::FunctionSignature, arg_index: usize| {
            saw_site = true;
            let pidx = sig.arg_param_index(arg_index);
            let is_path = sig.param_types.get(pidx).is_some_and(|t| {
                matches!(
                    t,
                    Type::Reference(inner)
                        if matches!(**inner, Type::Custom(ref n) if n == "Path" || n.ends_with("::Path"))
                )
            });
            if !is_path {
                all_path_asref = false;
            }
        };
        self.for_each_param_call_argument_site(body, param_name, func, &mut visit);
        saw_site && all_path_asref
    }


    fn statement_param_only_asref_runtime_forward(
        &self,
        stmt: &Statement<'ast>,
        param_name: &str,
        saw_forward: &mut bool,
    ) -> bool {
        match stmt {
            Statement::Expression { expr, .. }
            | Statement::Return {
                value: Some(expr), ..
            } => self.expression_param_only_asref_runtime_forward(expr, param_name, saw_forward),
            Statement::Let {
                value, else_block, ..
            } => {
                self.expression_param_only_asref_runtime_forward(value, param_name, saw_forward)
                    && else_block.as_ref().is_none_or(|b| {
                        b.iter().all(|s| {
                            self.statement_param_only_asref_runtime_forward(
                                s,
                                param_name,
                                saw_forward,
                            )
                        })
                    })
            }
            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expression_param_only_asref_runtime_forward(condition, param_name, saw_forward)
                    && then_block.iter().all(|s| {
                        self.statement_param_only_asref_runtime_forward(s, param_name, saw_forward)
                    })
                    && else_block.as_ref().is_none_or(|b| {
                        b.iter().all(|s| {
                            self.statement_param_only_asref_runtime_forward(
                                s,
                                param_name,
                                saw_forward,
                            )
                        })
                    })
            }
            Statement::Match { value, arms, .. } => {
                self.expression_param_only_asref_runtime_forward(value, param_name, saw_forward)
                    && arms.iter().all(|arm| {
                        self.expression_param_only_asref_runtime_forward(
                            arm.body,
                            param_name,
                            saw_forward,
                        )
                    })
            }
            Statement::While {
                body, condition, ..
            } => {
                self.expression_param_only_asref_runtime_forward(condition, param_name, saw_forward)
                    && body.iter().all(|s| {
                        self.statement_param_only_asref_runtime_forward(s, param_name, saw_forward)
                    })
            }
            Statement::For { body, .. } | Statement::Loop { body, .. } => body.iter().all(|s| {
                self.statement_param_only_asref_runtime_forward(s, param_name, saw_forward)
            }),
            _ => true,
        }
    }


    fn expression_param_only_asref_runtime_forward(
        &self,
        expr: &Expression<'ast>,
        param_name: &str,
        saw_forward: &mut bool,
    ) -> bool {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if crate::analyzer::stdlib_method_traits::decompose_collection_key_lookup(expr)
                    .is_some_and(|(_, _, args)| {
                        args.iter().any(|(_, arg)| {
                            matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                                || matches!(
                                    arg,
                                    Expression::Unary {
                                        op: crate::parser::UnaryOp::Ref,
                                        operand,
                                        ..
                                    } if matches!(
                                        &**operand,
                                        Expression::Identifier { name, .. } if name == param_name
                                    )
                                )
                        })
                    })
                {
                    return false;
                }
                for (_, arg) in arguments {
                    let is_param = matches!(
                        arg,
                        Expression::Identifier { name, .. } if name == param_name
                    ) || matches!(
                        arg,
                        Expression::Unary {
                            op: crate::parser::UnaryOp::Ref,
                            operand,
                            ..
                        } if matches!(&**operand, Expression::Identifier { name, .. } if name == param_name)
                    );
                    if is_param {
                        *saw_forward = true;
                        if !self.call_function_is_asref_str_runtime(function) {
                            return false;
                        }
                    } else if !self.expression_param_only_asref_runtime_forward(
                        arg,
                        param_name,
                        saw_forward,
                    ) {
                        return false;
                    }
                }
                self.expression_param_only_asref_runtime_forward(function, param_name, saw_forward)
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if crate::analyzer::stdlib_method_traits::decompose_collection_key_lookup(expr)
                    .is_some_and(|(_, _, args)| {
                        args.iter().any(|(_, arg)| {
                            matches!(arg, Expression::Identifier { name, .. } if name == param_name)
                                || matches!(
                                    arg,
                                    Expression::Unary {
                                        op: crate::parser::UnaryOp::Ref,
                                        operand,
                                        ..
                                    } if matches!(
                                        &**operand,
                                        Expression::Identifier { name, .. } if name == param_name
                                    )
                                )
                        })
                    })
                {
                    return false;
                }
                let recv_asref = self
                    .infer_type_name(object)
                    .as_deref()
                    .and_then(
                        crate::codegen::rust::stdlib_method_traits::runtime_std_module_for_type,
                    )
                    .is_some()
                    || matches!(
                        &**object,
                        Expression::Identifier { name, .. }
                            if self.is_imported_runtime_std_module(name)
                                || self.param_type_is_asref_runtime_receiver(name)
                    );
                for (_, arg) in arguments {
                    let is_param = matches!(
                        arg,
                        Expression::Identifier { name, .. } if name == param_name
                    ) || matches!(
                        arg,
                        Expression::Unary {
                            op: crate::parser::UnaryOp::Ref,
                            operand,
                            ..
                        } if matches!(&**operand, Expression::Identifier { name, .. } if name == param_name)
                    );
                    if is_param {
                        *saw_forward = true;
                        if !recv_asref {
                            return false;
                        }
                    } else if !self.expression_param_only_asref_runtime_forward(
                        arg,
                        param_name,
                        saw_forward,
                    ) {
                        return false;
                    }
                }
                self.expression_param_only_asref_runtime_forward(object, param_name, saw_forward)
            }
            Expression::MacroInvocation { name, args, .. } => {
                // `vec![tenant]` is an owned collection literal, not an AsRef forward of
                // `tenant`. Other args of the same call (`sql`) must still qualify.
                // Only fail when the *tracked* param is placed inside a non-AsRef macro.
                if args.iter().any(|a| {
                    matches!(a, Expression::Identifier { name: n, .. } if n == param_name)
                        || matches!(
                            a,
                            Expression::Unary {
                                op: crate::parser::UnaryOp::Ref,
                                operand,
                                ..
                            } if matches!(&**operand, Expression::Identifier { name: n, .. } if n == param_name)
                        )
                }) {
                    // Formatting macros borrow; `vec!` / `format!` etc. are not AsRef module APIs.
                    let borrows_only = matches!(
                        name.as_str(),
                        "format"
                            | "println"
                            | "print"
                            | "eprintln"
                            | "eprint"
                            | "write"
                            | "writeln"
                    );
                    if borrows_only {
                        // Formatting macros borrow — not db/env AsRef runtime forwards.
                        // Must not set saw_forward or readonly string formals stay owned String.
                        true
                    } else {
                        false
                    }
                } else {
                    args.iter().all(|a| {
                        self.expression_param_only_asref_runtime_forward(a, param_name, saw_forward)
                    })
                }
            }
            Expression::Identifier { name, .. } if name == param_name => false,
            Expression::Binary { left, right, .. } => {
                self.expression_param_only_asref_runtime_forward(left, param_name, saw_forward)
                    && self.expression_param_only_asref_runtime_forward(
                        right,
                        param_name,
                        saw_forward,
                    )
            }
            Expression::Unary { operand, .. }
            | Expression::FieldAccess {
                object: operand, ..
            }
            | Expression::TryOp { expr: operand, .. }
            | Expression::Await { expr: operand, .. }
            | Expression::Cast { expr: operand, .. } => {
                self.expression_param_only_asref_runtime_forward(operand, param_name, saw_forward)
            }
            Expression::Block { statements, .. } => statements.iter().all(|s| {
                self.statement_param_only_asref_runtime_forward(s, param_name, saw_forward)
            }),
            _ => true,
        }
    }


    fn call_function_is_asref_str_runtime(&self, function: &Expression<'ast>) -> bool {
        self.call_expr_is_runtime_std_forward(function)
    }


    /// Call target is a scanned runtime std module API (`strings::is_empty`, `db::…`).
    fn call_expr_is_runtime_std_forward(&self, function: &Expression<'ast>) -> bool {
        match function {
            Expression::FieldAccess { object, .. } => matches!(
                &**object,
                Expression::Identifier { name, .. }
                    if self.is_imported_runtime_std_module(name)
                        || self.param_type_is_asref_runtime_receiver(name)
                        || crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(name)
            ),
            Expression::Identifier { name, .. } => {
                crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(name)
                    || name.contains("::")
                        && (self.is_imported_runtime_std_module(
                            crate::codegen::rust::stdlib_method_traits::runtime_module_segment_from_callee_path(
                                name,
                            ),
                        ) || crate::codegen::rust::stdlib_method_traits::is_runtime_std_module(
                            crate::codegen::rust::stdlib_method_traits::runtime_module_segment_from_callee_path(
                                name,
                            ),
                        ))
            }
            _ => false,
        }
    }


    /// Typed receiver for scanned runtime AsRef APIs (`client: Connection`), not a name list.
    fn param_type_is_asref_runtime_receiver(&self, name: &str) -> bool {
        self.current_function_params
            .iter()
            .find(|p| p.name == name)
            .is_some_and(|p| {
                crate::codegen::rust::stdlib_method_traits::type_is_runtime_asref_receiver(&p.type_)
            })
    }
}
