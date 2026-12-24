//! Types read from another module's declaration, as that module means them (`TypeScopes`): the result of
//! `geo::make_own` is geo's `Pair`, whatever `Pair` the calling file imports.

use std::borrow::Cow;

use super::AstConstraintWalker;
use crate::analyzer::FunctionSignature;
use crate::parser::Type;

impl<'a, 'ast> AstConstraintWalker<'a, 'ast> {
    /// The declared result of `callee` (the name the call is written with), whose signature is `sig`.
    pub(super) fn declared_result(&self, callee: &str, sig: &FunctionSignature) -> Option<Type> {
        let ret = sig.return_type.clone()?;
        let path = crate::parser::use_imports::through_imports(&self.analyzed.imported_paths, callee);
        // a bare name that no `use` brings in is a function of this file, and means what this file means
        Some(match path.as_deref().or(callee.contains("::").then_some(callee)) {
            Some(path) => self.as_declared_at(path, ret),
            None => ret,
        })
    }

    /// The key of the field table that `written` (a struct, or a variant with its payload) has where this function stands:
    /// inside `mod wide { .. }` a bare `Pair` is `wide::Pair`, whatever the file imports.
    pub(super) fn name_in_own_module<'n>(&self, written: &'n str) -> Cow<'n, str> {
        let module = &self.analyzed.module_path;
        if module.is_empty() {
            return Cow::Borrowed(written);
        }
        let own = format!("{}::{written}", module.join("::"));
        match self.struct_field_types {
            Some(fields) if fields.contains_key(&own) => Cow::Owned(own),
            _ => Cow::Borrowed(written),
        }
    }

    /// `written`, the path of a type (`g::Pair` after `use geo as g`), as the path of its declaration.
    pub(super) fn declared_type_path(&self, written: &str) -> String {
        crate::parser::use_imports::type_through_imports(&self.analyzed.imported_paths, written).unwrap_or_else(|| written.to_string())
    }

    /// `ty`, written in the declaration of a method of the type `owner`.
    pub(super) fn declared_by_type(&self, owner: &str, ty: Type) -> Type {
        let Some(scopes) = self.registry.and_then(|r| r.type_scopes()) else { return ty };
        match scopes.module_of_type(&self.declared_type_path(owner)) {
            Some(module) => scopes.as_declared_in(module, ty),
            None => ty,
        }
    }

    /// `ty`, written in the declaration at `path` (`geo::make_own`, `geo::Mesh::new`).
    fn as_declared_at(&self, path: &str, ty: Type) -> Type {
        match self.registry.and_then(|r| r.type_scopes()) {
            Some(scopes) => scopes.as_declared_from(&self.analyzed.module_path, path, ty),
            None => ty,
        }
    }
}
