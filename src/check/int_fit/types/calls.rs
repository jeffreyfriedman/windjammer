//! Calls: the signature a call means, its arguments, and the type it returns.

use super::super::decls::{leaf, norm, Fields, Sig};
use super::{either, filled, is_open, is_untyped, item_of, name_of, Walk};
use crate::parser::{Expression, Type, SLICE_SUGAR_METHOD};
use crate::type_inference::int_conversion_table::IntWidth;
use crate::type_inference::int_values::{peel, width};
use std::collections::HashMap;

impl Walk<'_, '_> {
    pub(super) fn call(
        &mut self,
        function: &Expression<'_>,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> Option<Type> {
        let Expression::Identifier { name, .. } = function else {
            self.type_of(function);
            self.arguments(None, arguments, "");
            return None;
        };
        if name == "Some" {
            let [(_, e)] = arguments else { return None };
            return Some(Type::Option(Box::new(
                self.type_of(e).unwrap_or(Type::Infer),
            )));
        }
        if let ("Box::new" | "Rc::new" | "Arc::new", [(_, e)]) = (name.as_str(), arguments) {
            let pointer = name.trim_end_matches("::new").to_string();
            return self
                .type_of(e)
                .map(|t| Type::Parameterized(pointer, vec![t]));
        }
        if let Some(local) = self.local(name) {
            let Type::FunctionPointer {
                params,
                return_type,
            } = local.ty.clone()
            else {
                self.arguments(None, arguments, "");
                return None;
            };
            let sig = Sig {
                params,
                ret: None,
                generics: Vec::new(),
            };
            self.arguments(Some(&sig), arguments, name);
            return return_type.map(|t| *t);
        }
        let sig = self.callee(name);
        self.arguments(sig.as_ref(), arguments, name);
        self.returned(sig?, arguments)
    }

    /// The type a call of `sig` returns: a type parameter of it is the type of the argument given for it.
    fn returned(
        &mut self,
        sig: Sig,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> Option<Type> {
        let ret = sig.ret?;
        if sig.generics.is_empty() {
            return Some(ret);
        }
        let mut given = HashMap::new();
        for (p, (_, e)) in sig.params.iter().zip(arguments) {
            if let Some(parameter) = name_of(p).filter(|n| sig.generics.iter().any(|g| g == n)) {
                if let Some(t) = self.unreported(|w| w.type_of(e)) {
                    given.entry(parameter.to_string()).or_insert(t);
                }
            }
        }
        Some(filled(&ret, &sig.generics, &given))
    }

    /// A second look at an expression that has been walked already.
    pub(super) fn unreported<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let reporting = std::mem::replace(&mut self.reporting, false);
        let r = f(self);
        self.reporting = reporting;
        r
    }

    /// The signature of the call `name(..)`: a function, `Type::function`, `Enum::Variant`, `module::function`.
    fn callee(&self, name: &str) -> Option<Sig> {
        let file = &self.file.file;
        let made = |fields: &Fields, of: &str| Sig {
            params: fields.iter().map(|(_, t)| t.clone()).collect(),
            ret: Some(Type::Custom(of.to_string())),
            generics: vec![
                "T".to_string(),
                "U".to_string(),
                "E".to_string(),
                "K".to_string(),
                "V".to_string(),
            ],
        };
        let Some((head, last)) = name.rsplit_once("::") else {
            let decls = self.home(name)?;
            return decls
                .function(name, file)
                .cloned()
                .or_else(|| decls.fields(name, file).map(|f| made(f, name)));
        };
        let owner = if head == "Self" {
            self.self_type.as_deref()?
        } else {
            leaf(head)
        };
        let decls = self.home(name)?;
        if let Some(fields) = decls.variant(owner, last, file) {
            return Some(made(fields, owner));
        }
        if let Some(sig) = decls.method(owner, last, file) {
            let mut sig = sig.clone();
            if matches!(&sig.ret, Some(Type::Custom(r)) if r == "Self") {
                sig.ret = Some(Type::Custom(owner.to_string()));
            }
            return Some(sig);
        }
        if let Some(module) = self.modules.get(owner) {
            return self.std_function(module, last);
        }
        if owner.starts_with(char::is_uppercase) {
            let (generics, _, params, ret) =
                crate::ir::stdlib_tables::shared_core_surface().declared_static(owner, last)?;
            return Some(Sig {
                params: params.iter().map(norm).collect(),
                ret: ret.as_ref().map(norm),
                generics,
            });
        }
        decls.function(last, file).cloned()
    }

    fn std_function(&self, module: &str, function: &str) -> Option<Sig> {
        let std = self.std?;
        let ret = std.std_return(module, function).map(norm);
        Some(Sig {
            params: std.std_params(module, function)?.iter().map(norm).collect(),
            ret,
            generics: Vec::new(),
        })
    }

    pub(super) fn method_call(
        &mut self,
        object: &Expression<'_>,
        method: &str,
        turbofish: &[Type],
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> Option<Type> {
        if let Expression::Identifier { name, .. } = object {
            if self.local(name).is_none() {
                if let Some(module) = self.modules.get(name) {
                    let sig = self.std_function(module, method);
                    self.arguments(sig.as_ref(), arguments, method);
                    return sig?.ret;
                }
            }
        }
        let Some(of) = self.type_of(object) else {
            self.arguments(None, arguments, method);
            return matches!(method, "len" | "count").then(|| Type::Custom("usize".to_string()));
        };
        let of = self.resolve(of);
        if let Some(t) = self.closure_method(&of, method, arguments) {
            return t;
        }
        if method == "push" && self.push(object, &of, arguments) {
            return None;
        }
        if method == "insert" && self.insert(object, &of, arguments) {
            return None;
        }
        if let (
            "fold",
            [(_, start), (
                _,
                Expression::Closure {
                    parameters, body, ..
                },
            )],
        ) = (method, arguments)
        {
            let (start, item) = (self.type_of(start), item_of(&of));
            let result = self.closure(
                parameters,
                body,
                &[
                    start.clone().unwrap_or(Type::Infer),
                    item.unwrap_or(Type::Infer),
                ],
            );
            return either(start, result);
        }
        let own = name_of(&of)
            .and_then(|n| self.decls.method(n, method, &self.file.file))
            .cloned();
        let is_own = own.is_some();
        let sig = own
            .or_else(|| self.surface(&of, method, turbofish))
            .or_else(|| self.surface(peel(&of), method, turbofish));
        if !is_own && method == SLICE_SUGAR_METHOD {
            // `x[a..b]`: an index takes any integer, as in `x[i]`
            self.arguments(None, arguments, method);
        } else if let Some(signed) = self.position_or(&of, method, arguments) {
            return Some(signed);
        } else {
            self.arguments(sig.as_ref(), arguments, method);
        }
        match sig.and_then(|s| s.ret) {
            Some(Type::Custom(r)) if r == "Self" => {
                name_of(&of).map(|n| Type::Custom(n.to_string()))
            }
            Some(t) => Some(t),
            None => match method {
                "clone" | "iter" | "to_owned" | "cloned" | "copied" | "into_iter" | "iter_mut"
                | "rev" | "take" | "skip" => Some(peel(&of).clone()),
                "len" | "count" => Some(Type::Custom("usize".to_string())),
                _ => None,
            },
        }
    }

    /// `text.find(x).unwrap_or(-1)` and `text.find(x) ?? -1`: a position with an `int` or a negative default is an `int`.
    fn position_or(
        &mut self,
        of: &Type,
        method: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> Option<Type> {
        let (Type::Option(item), "unwrap_or", [(_, default)]) = (peel(of), method, arguments)
        else {
            return None;
        };
        if width(item) != Some(IntWidth::Usize) {
            return None;
        }
        let is_int = self
            .type_of(default)
            .is_some_and(|t| width(&t) == Some(IntWidth::I64));
        (is_int || self.constant(default).is_some_and(|n| n < 0)).then_some(Type::Int)
    }

    /// A method declared by the std surface, with the receiver's types filled in.
    fn surface(&self, of: &Type, method: &str, turbofish: &[Type]) -> Option<Sig> {
        let of = if is_untyped(of) {
            Type::Int
        } else {
            of.clone()
        };
        let sig = crate::ir::stdlib_tables::shared_core_surface()
            .method_signature(&of, method, turbofish)?;
        Some(Sig {
            params: sig.params.iter().map(norm).collect(),
            ret: sig.ret.as_ref().map(norm),
            generics: Vec::new(),
        })
    }

    /// `items.map(|x| ..)`: the closure's parameter is an item of the receiver. `Some(t)`: handled, with the call's type.
    fn closure_method(
        &mut self,
        of: &Type,
        method: &str,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> Option<Option<Type>> {
        let [(
            _,
            Expression::Closure {
                parameters, body, ..
            },
        )] = arguments
        else {
            return None;
        };
        let item = item_of(of)?;
        let types = if parameters.len() == 1 {
            vec![item]
        } else {
            Vec::new()
        };
        let result = self.closure(parameters, body, &types);
        Some(match (method, peel(of)) {
            ("map", Type::Option(_)) => result.map(|t| Type::Option(Box::new(t))),
            ("map", _) => result.map(|t| Type::Vec(Box::new(t))),
            ("filter" | "take_while" | "skip_while" | "inspect", t) => Some(t.clone()),
            _ => None,
        })
    }

    /// The first `map.insert(k, v)` of a map with no declared types gives it both.
    fn insert(
        &mut self,
        map: &Expression<'_>,
        of: &Type,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> bool {
        let (Expression::Identifier { name, .. }, [(_, k), (_, v)]) = (map, arguments) else {
            return false;
        };
        let untyped_map = match peel(of) {
            Type::Custom(n) => n.as_str(),
            Type::Parameterized(n, args) if args.iter().all(is_open) => n.as_str(),
            _ => return false,
        };
        if !leaf(untyped_map).ends_with("Map") {
            return false;
        }
        let map = leaf(untyped_map).to_string();
        let types = [
            self.type_of(k).unwrap_or(Type::Infer),
            self.type_of(v).unwrap_or(Type::Infer),
        ];
        if !is_open(&types[1]) {
            self.decide(name, &Type::Parameterized(map, types.to_vec()));
        }
        true
    }

    /// The first `items.push(x)` of a list with no element type gives it one.
    fn push(
        &mut self,
        list: &Expression<'_>,
        of: &Type,
        arguments: &[(Option<String>, &Expression<'_>)],
    ) -> bool {
        let (Type::Vec(item), Expression::Identifier { name, .. }, [(_, e)]) =
            (peel(of), list, arguments)
        else {
            return false;
        };
        if !is_open(item) {
            return false;
        }
        if let Some(t) = self.type_of(e).filter(|t| !is_open(t)) {
            self.decide(name, &Type::Vec(Box::new(t)));
        }
        true
    }
}
