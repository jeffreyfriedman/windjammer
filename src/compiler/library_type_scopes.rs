//! The library's field table read by scope: `geo::Holder.p` is geo's `Pair`, and in a file with `use one::Pair` the bare
//! name `Pair` has the fields of `one::Pair` (`TypeScopes`). A program where every type name has one meaning gets the
//! table as it is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::analyzer::{SignatureRegistry, TypeScopes};
use crate::codegen::rust::CodeGenerator;
use crate::parser::{Program, Type};

type FieldTypes = HashMap<String, HashMap<String, Type>>;

pub(super) struct LibraryTypeScopes {
    scopes: TypeScopes,
    /// The module path of each source file, by its index.
    modules: Vec<String>,
}

impl LibraryTypeScopes {
    /// Reads the scopes from the parsed files, names every field type of `fields` by its declaration, and records the
    /// scopes in `registry`, where every reader of another module's declaration asks for them.
    pub(super) fn resolve(
        src_base: &Path,
        sources: &[(PathBuf, String)],
        programs: &[Program<'static>],
        mut fields: FieldTypes,
        registry: &mut SignatureRegistry,
    ) -> (Self, Arc<FieldTypes>) {
        let module_of = |file: &Path| crate::analyzer::type_collector::wj_file_to_module_path(src_base, file).unwrap_or_default().join("::");
        let modules: Vec<String> = sources.iter().map(|(file, _)| module_of(file)).collect();
        let scopes = TypeScopes::of_library(modules.iter().cloned().zip(programs));
        scopes.resolve_field_types(&mut fields);
        registry.set_type_scopes(scopes.clone());
        (Self { scopes, modules }, Arc::new(fields))
    }

    /// Field and variant-payload types of every file of the library (an enum declared in another module types
    /// `Shape::Sphere(0.5)`), over the merged struct fields; the first declaration of a name is kept.
    pub(super) fn library_fields(&self, global: &FieldTypes, programs: &[Program<'static>]) -> FieldTypes {
        let mut out = global.clone();
        for (module, p) in self.modules.iter().zip(programs) {
            for (k, v) in crate::type_inference::struct_field_registry::local_struct_field_table(p) {
                let v: HashMap<String, Type> = v.into_iter().map(|(field, ty)| (field, self.scopes.as_written_in(module, ty))).collect();
                // where two modules declare a name, each declaration also has its own path
                if !self.scopes.is_empty() && !module.is_empty() {
                    out.entry(format!("{module}::{k}")).or_insert_with(|| v.clone());
                }
                out.entry(k).or_insert(v);
            }
        }
        out
    }

    /// The library's field types as file `i` names them.
    pub(super) fn file_fields(&self, i: usize, library: &FieldTypes) -> FieldTypes {
        let mut out = library.clone();
        out.extend(self.scopes.fields_in_scope(&self.modules[i], library));
        out
    }

    /// The field types one file's IR is lowered with: the library's, with the types the file imports and then its own
    /// declarations winning over a homonym elsewhere.
    ///
    /// The file's names are laid over the library table for the duration of `f` and then undone, instead of
    /// copying the library table for every file (and every fixed-point round).
    pub(super) fn with_file_fields<R>(&self, library: &mut FieldTypes, i: usize, program: &Program<'static>, f: impl FnOnce(&FieldTypes) -> R) -> R {
        let mut local = self.scopes.fields_in_scope(&self.modules[i], library);
        local.extend(crate::type_inference::struct_field_registry::local_struct_field_table(program));
        let displaced: Vec<(String, Option<HashMap<String, Type>>)> =
            local.into_iter().map(|(k, v)| (k.clone(), library.insert(k, v))).collect();
        let out = f(library);
        for (k, previous) in displaced {
            match previous {
                Some(v) => {
                    library.insert(k, v);
                }
                None => {
                    library.remove(&k);
                }
            }
        }
        out
    }
}

/// The field types a program of one file is lowered with: those the generator already has (other crates') and the file's
/// own. Two `mod` blocks of the file that declare one name are kept apart as two modules of a library are.
pub(super) fn one_file_fields<'ast>(codegen: &mut CodeGenerator<'ast>, program: &Program<'ast>) -> FieldTypes {
    let mut fields = codegen.struct_field_types.clone();
    fields.extend(crate::type_inference::struct_field_registry::local_struct_field_table(program));
    let scopes = TypeScopes::of_library(std::iter::once((String::new(), program)));
    if !scopes.is_empty() {
        scopes.resolve_field_types(&mut fields);
        let named = scopes.fields_in_scope("", &fields);
        codegen.struct_field_types.extend(named.clone());
        fields.extend(named);
        codegen.signature_registry.set_type_scopes(scopes);
    }
    fields
}
