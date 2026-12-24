//! The error checks that stop a program before any code is generated or run, over every file of the program:
//! `wj build` (and `wj run --compiled` through it) and `wj test` (both engines) run the same list. `wj check` and
//! `wj run --interpret` run the whole checker, of which these are part.

use super::Program;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// Run every check over `program`; `emit` gets each rendered diagnostic. The first check with an error stops it.
pub fn stop(program: &Program, emit: &mut dyn FnMut(String)) -> Result<()> {
    // ADR-0026: a call that does not match a Rust crate's signature surface
    gate(&super::rust_crate_calls(program)?, false, emit, |n, _| format!("{n} error(s) in calls into Rust crates"))?;
    // WJ0013 / WJ0019 / WJ0194, and the extension rule's WJ0223 / WJ0015, from the resolver
    gate(&super::resolver_errors(program), false, emit, |n, _| {
        format!("{n} call(s) or item use(s) the resolver rejects (wrong argument count, private item, ambiguous or unimported extension method)")
    })?;
    // ADR-0002 and ADR-0049: what the program changes
    let found = super::mutability(program);
    let only_missing_mut = found.report.diagnostics.iter().filter(|d| d.is_error()).all(|d| d.code == super::local_mut::CODE);
    gate(&found, true, emit, |n, rest| {
        if only_missing_mut {
            format!("{n} local binding(s) changed without `mut`: {rest} (`wj fix` adds the `mut`)")
        } else {
            format!("{n} error(s) in what the program changes")
        }
    })?;
    gate(&super::missing_modules(program), true, emit, |n, _| format!("{n} import(s) name a module that does not exist"))?;
    // a `std::` path std does not declare would reach Rust's own std, past the effects and the grant
    gate(&super::std_names(program, false, true), false, emit, |n, _| format!("{n} path(s) or import(s) name something std does not declare"))?;
    gate(&super::iterator_as_list(program), true, emit, |n, rest| {
        format!("{n} iterator(s) used as a list (WJ0035): {rest} (`wj check --fix` adds the `.collect()`)")
    })?;
    gate(&super::for_iterable(program), true, emit, |n, _| format!("{n} `for` loop(s) over a value that is not iterable (WJ0210)"))?;
    number_types(program, emit)?;
    gate(&super::taint_findings(program), true, emit, |n, _| format!("{n} flow(s) of untrusted data into a command, file path or query (WJ0173)"))
}

/// ADR-0015: a number of one type given to a place of another, without a cast.
fn number_types(program: &Program, emit: &mut dyn FnMut(String)) -> Result<()> {
    gate(&super::mismatched_types(program), true, emit, |n, _| {
        format!("{n} value(s) given to a place of another type (WJ0003; `wj fix` writes the casts it can)")
    })
}

/// Stop a compiled run (`wj run --compiled`, which does not run [`stop`]) of the program at `path` that names a std module
/// internal to the runtime (`std::caps`), in its own files or a dependency's, a std module that does not exist, or a
/// `std::` path std does not declare, or that gives a number to a place of another type.
pub fn stop_compiled_run(path: &Path, emit: &mut dyn FnMut(String)) -> Result<()> {
    let program = Program::at(path)?;
    gate(&super::std_names(&program, true, true), false, emit, |n, _| {
        format!("{n} use(s) of a std module or path that is internal to the runtime or that std does not declare")
    })?;
    number_types(&program, emit)
}

const STOPS: &str = "the build stops before generating code";

fn gate(checked: &super::Checked, warnings: bool, emit: &mut dyn FnMut(String), message: impl Fn(usize, &str) -> String) -> Result<()> {
    let source_of = |f: &str| checked.sources.get(f).cloned();
    let mut errors = 0;
    for d in &checked.report.diagnostics {
        errors += usize::from(d.is_error());
        if warnings || d.is_error() {
            emit(crate::diagnostics::render::render(d, &source_of));
        }
    }
    if errors > 0 {
        let m = message(errors, STOPS);
        bail!(if m.contains(STOPS) { m } else { format!("{m}: {STOPS}") });
    }
    Ok(())
}

/// The programs `wj test` runs for `files`: a test file of a package with a crate root runs in the whole package (one
/// program for all of them, the one `interpreter::loader::test_program_files` loads); any other test file is a
/// program of its own.
pub fn test_programs(files: &[PathBuf]) -> Result<Vec<Program>> {
    use crate::module_system::{script_modules::canon, sources};
    use std::collections::HashSet;
    // per package: its files and their canonical paths (membership in O(1), not a canonicalize per pair)
    let mut packages: Vec<(PathBuf, Vec<PathBuf>, HashSet<PathBuf>)> = Vec::new();
    let mut out = Vec::new();
    for file in files {
        match sources::package_crate_root(file) {
            Some((root, entry)) => {
                if !packages.iter().any(|(r, _, _)| *r == root) {
                    let all: Vec<PathBuf> = sources::program_sources(&root, &entry)?.into_iter().map(|s| s.file).collect();
                    let seen = all.iter().map(|f| canon(f)).collect();
                    packages.push((root.clone(), all, seen));
                }
                let Some((_, all, seen)) = packages.iter_mut().find(|(r, _, _)| *r == root) else { continue };
                for f in super::files::collect(file)? {
                    if seen.insert(canon(&f)) {
                        all.push(f);
                    }
                }
            }
            None => out.push(Program::at(file)?),
        }
    }
    for (root, mut all, _) in packages {
        all.sort();
        out.push(Program::of(&root, &all)?);
    }
    Ok(out)
}

/// Stop `wj test` on what stops a build of the selected test files.
pub fn stop_tests<'f>(files: impl Iterator<Item = &'f Path>) -> Result<()> {
    let mut files: Vec<PathBuf> = files.map(Path::to_path_buf).collect();
    files.sort();
    files.dedup();
    for program in test_programs(&files)? {
        stop(&program, &mut |text| crate::neprintln!("{text}"))?;
    }
    Ok(())
}
