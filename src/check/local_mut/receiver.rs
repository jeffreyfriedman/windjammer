//! WJ0203: a trait implementation changes `self` in a method its trait declares `&self`.
//!
//! A trait method's declared receiver is the contract every implementation follows (W0016): the implementation is
//! generated with the trait's `&self`, so a body that assigns a field of `self`, changes an element, or calls a
//! method that changes one is rejected by rustc (E0594 / E0596), while `wj run` would apply the change. The check
//! reports it before either runs, at the change, with the trait's declaration as the second place.
//!
//! Decided from declarations and solver facts, never from names' shapes: the receiver is the one the trait writes
//! (`&self`), in the program or in a Windjammer source dependency (`dep_sources`); what changes `self` is what the
//! local-mutability walk (`walk.rs`, WJ0051) counts as a change of a value binding. Not judged: a trait no source
//! declares (std, a Rust crate), a trait name declared more than once with receivers that disagree, and an
//! implementation that writes `&mut self` itself.

use super::facts::Facts;
use super::walk::{Change, Found, Kind, Walker};
use crate::check::front::Parsed;
use crate::diagnostics::{Diagnostic, SourceIndex};
use crate::parser::ast::core::{FunctionDecl, ImplBlock, Item, TraitDecl};
use crate::parser::ast::ownership::OwnershipHint;
use crate::type_classification::type_name_leaf;
use std::collections::HashMap;
use std::path::Path;

/// The registry code.
pub const CODE: &str = "WJ0203";

/// One declaration of a trait: the file that holds it.
struct Home<'p, 'a> {
    decl: &'p TraitDecl<'a>,
    file: String,
}

fn traits<'p, 'a>(items: &'p [Item<'a>], file: &str, out: &mut HashMap<String, Vec<Home<'p, 'a>>>) {
    for item in items {
        match item {
            Item::Trait { decl, .. } => out.entry(type_name_leaf(&decl.name).to_string()).or_default().push(Home { decl, file: file.to_string() }),
            Item::Mod { items, .. } => traits(items, file, out),
            _ => {}
        }
    }
}

fn trait_impls<'p>(items: &'p [Item<'static>], out: &mut Vec<&'p ImplBlock<'static>>) {
    for item in items {
        match item {
            Item::Impl { block, .. } if block.trait_name.is_some() => out.push(block),
            Item::Mod { items, .. } => trait_impls(items, out),
            _ => {}
        }
    }
}

fn receiver(f: &[crate::parser::ast::core::Parameter<'_>]) -> Option<OwnershipHint> {
    f.first().filter(|p| p.name == "self").map(|p| p.ownership.clone())
}

/// The declaration that makes `method` of the trait named `leaf` a `&self` method: every source declaration of that
/// trait name has the method and writes `&self` on it. `None` when no declaration decides it.
fn shared_by_declaration<'h, 'p, 'a>(homes: &'h [Home<'p, 'a>], method: &str) -> Option<&'h Home<'p, 'a>> {
    let declares = |h: &Home<'_, '_>| h.decl.methods.iter().find(|m| m.name == method).and_then(|m| receiver(&m.parameters)) == Some(OwnershipHint::Ref);
    if homes.iter().all(declares) {
        homes.first()
    } else {
        None
    }
}

/// Line, column and byte range of the receiver of `Trait::method` in `file` (a parse with true spans; only run for a
/// diagnostic that is being reported).
fn receiver_span(file: &str, text: &str, trait_name: &str, method: &str) -> Option<crate::parser::span_log::NodeSpan> {
    let tokens = std::panic::catch_unwind(|| crate::lexer::Lexer::new(text).tokenize_with_locations()).ok()?;
    let mut parser = crate::parser::Parser::new_with_source(tokens, file.to_string(), text.to_string());
    parser.enable_span_log();
    let program = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())).ok()?.ok()?;
    let mut homes = HashMap::new();
    traits(&program.items, file, &mut homes);
    let m = homes.get(trait_name)?.first()?.decl.methods.iter().find(|m| m.name == method)?;
    parser.span_snapshot().param(&m.parameters, 0)
}

fn label(f: &Found) -> String {
    let what = match &f.change {
        Change::Assign { .. } => "`self` is assigned here".to_string(),
        Change::Field => "a field of `self` is assigned here".to_string(),
        Change::Element => "an element of `self` is assigned here".to_string(),
        Change::Method(m) => format!("`{m}` changes `self` here"),
        Change::Argument(c) => format!("`{c}` changes `self` here"),
        Change::LendMut => "`self` is lent for change here".to_string(),
    };
    if f.in_closure {
        format!("{what} (inside a closure)")
    } else {
        what
    }
}

/// `WJ0203` diagnostics for every file of one program. `root`: where the program's `wj.toml` is looked for (its
/// Windjammer source dependencies declare traits too).
pub fn run(parsed: &[&Parsed], facts: &Facts, root: Option<&Path>, out: &mut Vec<Diagnostic>) {
    let mut blocks: Vec<(&Parsed, &ImplBlock<'static>)> = Vec::new();
    for p in parsed.iter().filter(|p| !facts.unanalyzed.contains(&p.file)) {
        let mut found = Vec::new();
        trait_impls(&p.program.items, &mut found);
        blocks.extend(found.into_iter().map(|b| (*p, b)));
    }
    edit_agreement(&blocks, parsed, out);
    // plain `self` and `&self` are judged by the body; `&mut self` is itself the declaration of a change
    let judged = |f: &FunctionDecl<'_>| matches!(receiver(&f.parameters), Some(OwnershipHint::Inferred | OwnershipHint::Ref | OwnershipHint::Mut));
    if !blocks.iter().any(|(_, b)| b.functions.iter().any(judged)) {
        return;
    }
    let mut table: HashMap<String, Vec<Home<'_, '_>>> = HashMap::new();
    for p in parsed {
        traits(&p.program.items, &p.file, &mut table);
    }
    let deps = root
        .and_then(crate::check::effects::manifest_path)
        .and_then(|m| m.parent().map(Path::to_path_buf))
        .map(|dir| crate::check::dep_sources::load(&dir))
        .unwrap_or_default();
    for f in deps.iter().flat_map(|d| &d.files) {
        traits(&f.program.items, &f.file.to_string_lossy(), &mut table);
    }
    for (p, block) in blocks {
        let trait_name = block.trait_name.as_deref().unwrap_or_default();
        let leaf = type_name_leaf(trait_name);
        let Some(homes) = table.get(leaf) else { continue };
        for f in block.functions.iter().filter(|f| judged(f)) {
            let Some(home) = shared_by_declaration(homes, &f.name) else { continue };
            let ix = SourceIndex::new(p.file.clone(), &p.text);
            let owner = type_name_leaf(&block.type_name);
            let mut d = if receiver(&f.parameters) == Some(OwnershipHint::Mut) {
                let Some(sp) = p.parser.span_snapshot().param(&f.parameters, 0) else { continue };
                Diagnostic::error(CODE, format!("`{owner}::{}` declares `&mut self`, but trait `{leaf}` declares `{}(&self)`", f.name, f.name))
                    .at(ix.span(sp.byte_start, sp.byte_end).with_label("an implementation follows the receiver its trait declares"))
            } else {
                let mut w = Walker::new(facts).with_loop_mut(p.parser.loop_mut_bindings()).watching_receiver();
                w.function(f);
                let Some(change) = w.found.iter().find(|x| x.binding.kind == Kind::Receiver) else { continue };
                let Some(at) = crate::check::locate::Locator::new(&ix).word(&change.at, "self") else { continue };
                Diagnostic::error(CODE, format!("`{owner}::{}` changes `self`, but trait `{leaf}` declares `{}(&self)`", f.name, f.name)).at(at.with_label(label(change)))
            };
            let text = if home.file == p.file { Some(p.text.clone()) } else { std::fs::read_to_string(&home.file).ok() };
            match text.as_deref().and_then(|t| receiver_span(&home.file, t, leaf, &f.name).map(|sp| (t, sp))) {
                Some((t, sp)) if home.file == p.file => {
                    let _ = t;
                    d = d.with_secondary(ix.span(sp.byte_start, sp.byte_end).with_label(format!("`{leaf}::{}` declares a shared receiver here", f.name)));
                }
                Some((_, sp)) => d = d.with_note(format!("`{leaf}::{}` declares `&self` at {}:{}:{}", f.name, home.file, sp.line, sp.column)),
                None => d = d.with_note(format!("`{leaf}::{}` declares `&self` in {}", f.name, home.file)),
            }
            out.push(
                d.with_help(format!("declare `fn {}(&mut self, ..)` in trait `{leaf}` when an implementation may change `self`; every implementation and caller then follows it", f.name))
                    .with_note("a trait method's declared receiver is the contract of every implementation: `wj run` would apply this change, and a compiled build rejects it (`self` is behind `&`)"),
            );
        }
    }
}

/// WJ0218: an implementation's parameter is `edit` where its trait's is not, or the other way. The trait's
/// declaration is what a call through `dyn Trait` or a generic reads, so the two agree parameter by parameter.
/// Judged only against the program's own trait declarations, when every declaration of the name agrees.
fn edit_agreement(
    blocks: &[(&Parsed, &ImplBlock<'static>)],
    parsed: &[&Parsed],
    out: &mut Vec<Diagnostic>,
) {
    use crate::parser::edit_marker::is_edit_parameter;
    if blocks.is_empty() {
        return;
    }
    let mut table: HashMap<String, Vec<Home<'_, '_>>> = HashMap::new();
    for p in parsed {
        traits(&p.program.items, &p.file, &mut table);
    }
    let edits = |ps: &[crate::parser::ast::core::Parameter<'_>]| -> Vec<(String, bool)> {
        ps.iter()
            .filter(|p| p.name != "self")
            .map(|p| (p.name.clone(), is_edit_parameter(p)))
            .collect()
    };
    for (p, block) in blocks {
        let leaf = type_name_leaf(block.trait_name.as_deref().unwrap_or_default());
        let Some(homes) = table.get(leaf) else {
            continue;
        };
        for f in &block.functions {
            let declared: Vec<Vec<(String, bool)>> = homes
                .iter()
                .filter_map(|h| h.decl.methods.iter().find(|m| m.name == f.name))
                .map(|m| edits(&m.parameters))
                .collect();
            let Some(want) = declared.first() else {
                continue;
            };
            if declared.len() != homes.len()
                || declared
                    .iter()
                    .any(|d| d.iter().map(|x| x.1).ne(want.iter().map(|x| x.1)))
            {
                continue;
            }
            let have = edits(&f.parameters);
            let offset = usize::from(f.parameters.first().is_some_and(|x| x.name == "self"));
            for (i, ((name, edit), (_, trait_edit))) in have.iter().zip(want.iter()).enumerate() {
                if edit == trait_edit {
                    continue;
                }
                let Some(sp) = p.parser.span_snapshot().param(&f.parameters, i + offset) else {
                    continue;
                };
                let ix = SourceIndex::new(p.file.clone(), &p.text);
                let owner = type_name_leaf(&block.type_name);
                let (msg, help) = if *edit {
                    (
                        format!("`{owner}::{}` declares `edit {name}`, but trait `{leaf}` declares `{name}` without `edit`", f.name),
                        format!("declare `edit {name}` in trait `{leaf}` when an implementation may change it; every implementation and caller then follows it"),
                    )
                } else {
                    (
                        format!("trait `{leaf}` declares `edit {name}`, but `{owner}::{}` declares `{name}` without `edit`", f.name),
                        format!("write `edit {name}` here: an implementation follows its trait's parameters"),
                    )
                };
                out.push(
                    Diagnostic::error(super::edit_marker::CODE, msg)
                        .at(ix.span(sp.byte_start, sp.byte_end).with_label("an implementation follows the parameters its trait declares"))
                        .with_help(help)
                        .with_note("a call through the trait (`dyn` or a generic) reads the trait's declaration, so the two say the same `edit`"),
                );
            }
        }
    }
}
