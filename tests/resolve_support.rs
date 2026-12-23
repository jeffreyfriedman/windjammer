//! Shared helpers for `resolve_*_test.rs` (not itself a test binary).
#![allow(dead_code)]

use windjammer::lexer::Lexer;
use windjammer::parser::{Parser, Program};
use windjammer::resolve::{
    implicit_reexports, private_uses, resolve_program, resolve_program_unmemoized, CallResolution, DefId, Found, Ns,
    ParsedFile, Reason, Res, ResolvedProgram,
};

pub fn parse(code: &str) -> &'static Program<'static> {
    let mut lexer = Lexer::new(code);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    Box::leak(Box::new(parser.parse().expect("parse")))
}

/// Resolve `(module_path, source)` pairs; module path uses `::` and `""` is the root file.
pub fn resolve_files(files: &[(&str, &str)]) -> ResolvedProgram<'static> {
    let parsed: Vec<ParsedFile<'static>> = files
        .iter()
        .map(|(m, src)| {
            let path: Vec<String> = m
                .split("::")
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            ParsedFile::new(path, format!("{m}.wj").into(), parse(src))
        })
        .collect();
    // every inline program of the resolve suites is also a case of the memo-equivalence gate
    assert_memo_equivalent(&parsed, &files.iter().map(|(m, _)| *m).collect::<Vec<_>>().join(","));
    resolve_program(&parsed)
}

/// Everything the resolver reports for a program, as text: calls, function references, method findings, the report
/// with its diagnostics, impl links, implicit re-exports and private uses.
pub fn resolution_text(rp: &ResolvedProgram<'_>) -> String {
    let impls: Vec<_> = rp.collected.impls.iter().map(|i| (i.self_def, i.trait_def)).collect();
    format!(
        "calls {:#?}\nfn_refs {:?}\nambiguous {:?}\nopen {:?}\nextension {:?}\nreport {:?}\nimpls {impls:?}\nreexports {:?}\nprivate {:?}",
        rp.calls,
        rp.fn_refs,
        rp.ambiguous_methods,
        rp.open_trait_calls,
        rp.extension_calls,
        rp.report,
        implicit_reexports(rp),
        private_uses(rp)
    )
}

/// Look every name the program mentions (items, imports, the first name of every import path, one name nothing
/// defines) up in every module, in both namespaces; `reversed` walks the same lookups in the opposite order. The
/// result is sorted, so two sweeps differ only when an answer does.
pub fn lookup_sweep(rp: &ResolvedProgram<'_>, reversed: bool) -> Vec<(DefId, String, bool, Vec<Found>)> {
    let c = &rp.collected;
    let mut modules: Vec<DefId> = c.modules.keys().copied().collect();
    modules.sort();
    let mut names: Vec<String> = vec!["no_such_name".to_string()];
    for scope in c.modules.values() {
        names.extend(scope.items.keys().cloned());
        for u in &scope.uses {
            names.extend(u.segments.first().cloned());
            names.extend(u.segments.last().cloned());
        }
    }
    names.sort();
    names.dedup();
    let mut keys: Vec<(DefId, String, bool)> = Vec::new();
    for m in &modules {
        for n in &names {
            keys.push((*m, n.clone(), true));
            keys.push((*m, n.clone(), false));
        }
    }
    if reversed {
        keys.reverse();
    }
    let mut out: Vec<_> = keys
        .into_iter()
        .map(|(m, n, ty)| {
            let found = c.lookup(m, &n, if ty { Ns::Type } else { Ns::Value });
            (m, n, ty, found)
        })
        .collect();
    out.sort_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
    out
}

/// The lookup memo must not change an answer: resolve `files` with the memo on and with it off
/// (`resolve_program_unmemoized`) and compare everything, then every lookup of [`lookup_sweep`] in both orders (a
/// memo entry stored by one lookup must not change a later one). Returns how many lookups the sweep compared.
#[track_caller]
pub fn assert_memo_equivalent(files: &[ParsedFile<'static>], what: &str) -> usize {
    let on = resolve_program(files);
    let off = resolve_program_unmemoized(files);
    let (with, without) = (resolution_text(&on), resolution_text(&off));
    if with != without {
        let at = with.lines().zip(without.lines()).position(|(a, b)| a != b).unwrap_or(0);
        let show = |t: &str| t.lines().skip(at.saturating_sub(12)).take(20).collect::<Vec<_>>().join("\n");
        panic!("{what}: the memo changed the resolution\n--- memo on\n{}\n--- memo off\n{}", show(&with), show(&without));
    }
    let fresh = lookup_sweep(&off, false);
    let same = |got: Vec<(DefId, String, bool, Vec<Found>)>, why: &str| {
        if let Some((g, f)) = got.iter().zip(&fresh).find(|(g, f)| g != f) {
            panic!("{what}: {why}\n  got   {g:?}\n  fresh {f:?}");
        }
        assert_eq!(got.len(), fresh.len(), "{what}: {why}");
    };
    same(lookup_sweep(&on, false), "the memo changed a lookup (forward sweep, memo on against off)");
    same(lookup_sweep(&resolve_program(files), true), "the memo changed a lookup (reverse sweep, memo on against off)");
    // the memo-off run is itself independent of the order of the lookups
    same(lookup_sweep(&off, true), "a fresh lookup depends on the lookups before it");
    fresh.len()
}

pub fn resolve_one(src: &str) -> ResolvedProgram<'static> {
    resolve_files(&[("", src)])
}

pub fn def(rp: &ResolvedProgram<'_>, path: &str) -> DefId {
    rp.defs().find_one(path).unwrap_or_else(|| {
        panic!(
            "no unique def at `{path}`; have {:?}",
            rp.defs().find_path(path)
        )
    })
}

/// The single call to `callee` inside the function at `fn_path`.
pub fn call<'r>(rp: &'r ResolvedProgram<'_>, fn_path: &str, callee: &str) -> &'r CallResolution {
    let hits: Vec<_> = rp
        .calls_in(fn_path)
        .into_iter()
        .filter(|c| c.callee == callee)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "calls to `{callee}` in `{fn_path}`: {hits:?}"
    );
    hits[0]
}

pub fn res<'r>(rp: &'r ResolvedProgram<'_>, fn_path: &str, callee: &str) -> &'r Res {
    &call(rp, fn_path, callee).res
}

#[track_caller]
pub fn assert_def(rp: &ResolvedProgram<'_>, fn_path: &str, callee: &str, target: &str) {
    assert_eq!(
        res(rp, fn_path, callee),
        &Res::Def(def(rp, target)),
        "{callee} in {fn_path}"
    );
}

pub fn is_external(r: &Res) -> bool {
    matches!(r, Res::Unresolved(Reason::External(_)))
}
