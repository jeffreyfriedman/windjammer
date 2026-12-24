//! Writes through `map[key]`.
//!
//! Rust's maps have a shared `map[key]` only, so a write names the operation it is: `map[key] = v` inserts (a new key is
//! added, an old one takes the new value), and every write *inside* a stored value (`map[key] += 1`, `map[key].n = 2`,
//! `map[key].push(x)`) goes through `get_mut` and stops when the key is not there, as reading it does.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;

/// What a program that writes into the value of a missing key stops with; the interpreter says the same.
const NO_KEY: &str = "key not found in map";

impl<'ast> CodeGenerator<'ast> {
    /// The value type of `object`, when it is a map.
    pub(in crate::codegen::rust) fn map_value_type(&self, object: &Expression<'ast>) -> Option<Type> {
        match self.infer_expression_type(object).as_ref().map(Self::peel_reference_type) {
            Some(Type::Parameterized(name, args)) if crate::type_classification::is_map_type_name(name) && args.len() == 2 => Some(args[1].clone()),
            _ => None,
        }
    }

    /// Is `place` a `map[key]` itself?
    pub(in crate::codegen::rust) fn is_map_entry(&self, place: &Expression<'ast>) -> bool {
        matches!(place, Expression::Index { object, index, .. }
            if !matches!(index, Expression::Range { .. }) && self.map_value_type(object).is_some())
    }

    /// `map[key]` as a place to write into: a `&mut` to the stored value.
    pub(in crate::codegen::rust) fn map_entry_mut(map: &str, key: &str) -> String {
        format!("{map}.get_mut({key}).expect(\"{NO_KEY}\")")
    }

    /// Does `receiver.method(..)` change a value that is reached through `map[key]`?
    fn call_writes_into_map_entry(&self, receiver: &Expression<'ast>, method: &str) -> bool {
        let through_map = {
            let mut place = receiver;
            loop {
                if self.is_map_entry(place) {
                    break true;
                }
                match place {
                    Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => place = object,
                    _ => break false,
                }
            }
        };
        if !through_map {
            return false;
        }
        let Some(ty) = self.infer_expression_type(receiver).as_ref().and_then(Self::type_to_name) else { return false };
        let registry = self.global_signature_registry().unwrap_or(&self.signature_registry);
        match self.self_receiver_upgrades.get(&format!("{ty}::{method}")) {
            Some(mode) => *mode == crate::analyzer::OwnershipMode::MutBorrowed,
            None => crate::codegen::rust::stdlib_method_traits::method_call_mutates_receiver(method, Some(&ty), registry),
        }
    }

    /// The receiver of `object.method(..)`, reached through `get_mut` where the call changes a value in a map.
    pub(in crate::codegen::rust) fn receiver_or_map_entry(&mut self, object: &Expression<'ast>, method: &str) -> String {
        let outer_target = self.generating_assignment_target;
        self.generating_assignment_target |= self.call_writes_into_map_entry(object, method);
        let receiver = self.mut_scalar_receiver(object);
        self.generating_assignment_target = outer_target;
        receiver
    }

    /// `map[key] = value` (`value` is generated already). The value is computed before the key, as for a list and as the
    /// interpreter does.
    fn generate_map_store(&mut self, target: &Expression<'ast>, value: &Expression<'ast>, value_str: &str) -> Option<String> {
        let Expression::Index { object, index, .. } = target else { return None };
        if !self.is_map_entry(target) {
            return None;
        }
        let (outer_target, outer_field) = (self.generating_assignment_target, self.in_field_access_object);
        self.generating_assignment_target = true;
        self.in_field_access_object = true;
        let map = self.generate_expression(object);
        self.in_field_access_object = outer_field;
        self.generating_assignment_target = false;
        let key = self.index_operand(object, index);
        self.generating_assignment_target = outer_target;
        let key = self.owned_map_key(index, key);
        Some(if matches!(value, Expression::Literal { .. } | Expression::Identifier { .. }) {
            format!("{map}.insert({key}, {value_str})")
        } else {
            format!("{{ let value = {value_str}; {map}.insert({key}, value); }}")
        })
    }

    /// The statement `target = value`: `output` holds `target = ` from `start` on.
    pub(in crate::codegen::rust) fn finish_store(&mut self, mut output: String, start: usize, target: &Expression<'ast>, value: &Expression<'ast>, value_str: &str) -> String {
        match self.generate_map_store(target, value, value_str) {
            Some(store) => {
                output.replace_range(start.., &store);
                output.push_str(if store.ends_with('}') { "\n" } else { ";\n" });
            }
            None => {
                output.push_str(value_str);
                output.push_str(";\n");
            }
        }
        output
    }

    /// The statement `target op= value`: `output` holds all of it but the value. `m[a] += m[b]` on text reads the added text
    /// before the entry is borrowed for writing.
    pub(in crate::codegen::rust) fn finish_compound_write(&self, mut output: String, target: &Expression<'ast>, value: &Expression<'ast>, value_str: &str) -> String {
        if self.compound_write_reads_its_own_map(target, value) && value_str.starts_with('&') {
            let write = output.split_off(output.len() - output.trim_start().len());
            output.push_str(&format!("{{ let value = String::from({value_str}); {write}&value; }}\n"));
        } else {
            output.push_str(value_str);
            output.push_str(";\n");
        }
        output
    }

    /// Is `target` a text entry of a map, and does `value` read from the same root place? Both are decided from the
    /// declared map value type and the value's syntax tree, not from the generated text.
    fn compound_write_reads_its_own_map(&self, target: &Expression<'ast>, value: &Expression<'ast>) -> bool {
        let Expression::Index { object, .. } = target else { return false };
        let is_text_map = self.map_value_type(object).is_some_and(|ty| crate::codegen::rust::types::is_windjammer_text_type(&ty));
        is_text_map && self.extract_root_identifier(target).is_some_and(|root| Self::expression_reads_name(value, &root))
    }

    /// Does `expr` mention the variable `name` anywhere?
    fn expression_reads_name(expr: &Expression<'ast>, name: &str) -> bool {
        let reads = |e: &Expression<'ast>| Self::expression_reads_name(e, name);
        match expr {
            Expression::Identifier { name: n, .. } => n == name,
            Expression::Binary { left, right, .. } => reads(left) || reads(right),
            Expression::Unary { operand, .. } => reads(operand),
            Expression::FieldAccess { object, .. } => reads(object),
            Expression::Index { object, index, .. } => reads(object) || reads(index),
            Expression::Cast { expr, .. } | Expression::TryOp { expr, .. } => reads(expr),
            Expression::Call { function, arguments, .. } => reads(function) || arguments.iter().any(|(_, a)| reads(a)),
            Expression::MethodCall { object, arguments, .. } => reads(object) || arguments.iter().any(|(_, a)| reads(a)),
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements.iter().any(|e| reads(e)),
            _ => false,
        }
    }

    /// The key of an insert is the map's own: text and other values that live elsewhere are copied.
    fn owned_map_key(&self, index: &Expression<'ast>, key: String) -> String {
        let ty = self.infer_expression_type(index);
        if key.starts_with('"') || ty.as_ref().map(Self::peel_reference_type).is_some_and(crate::codegen::rust::types::is_windjammer_text_type) {
            return crate::codegen::rust::string_utilities::coerce_expr_to_owned_string(&key);
        }
        let place = matches!(index, Expression::Identifier { .. } | Expression::FieldAccess { .. } | Expression::Index { .. });
        let copied = key.starts_with("*(") || ty.is_some_and(|t| self.is_type_copy(&t));
        if place && !copied && !key.ends_with(".clone()") { format!("{key}.clone()") } else { key }
    }
}
