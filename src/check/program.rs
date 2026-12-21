//! One program as its checks see it: the source files read once and parsed at most once, on first use. Every check of a
//! `Program` reads that one parse; it owns the ASTs, so dropping the `Program` frees them.

use super::front::{self, Parsed};
use super::{effects, files, project, Checked};
use crate::diagnostics::{Diagnostic, Report};
use crate::resolve::ParsedFile;
use anyhow::{anyhow, bail, Result};
use std::cell::OnceCell;
use std::path::{Path, PathBuf};

/// The source files of one program.
pub struct Program {
    pub(super) root: PathBuf,
    pub(super) sources: Vec<(String, String)>,
    front: OnceCell<Front>,
}

/// The parse of every source, in source order.
struct Front {
    /// The files that parse.
    parsed: Vec<Parsed>,
    /// Why each of the others does not.
    syntax: Vec<Diagnostic>,
    /// The first of those files and the parser's own message for it.
    first_unparsed: Option<(String, String)>,
}

impl Program {
    /// The program at `path` (a file or a project directory).
    pub fn at(path: &Path) -> Result<Self> {
        Self::of(path, &files::collect(path)?)
    }

    /// The program of the files `paths`, checked at `root`.
    pub fn of(root: &Path, paths: &[PathBuf]) -> Result<Self> {
        let sources = paths
            .iter()
            .map(|p| {
                let file = p.display().to_string();
                let text =
                    std::fs::read_to_string(p).map_err(|e| anyhow!("reading {file}: {e}"))?;
                Ok((file, text))
            })
            .collect::<Result<_>>()?;
        Ok(Self::from_sources(root, sources))
    }

    /// The program of in-memory `(path, text)` sources, checked at `root`.
    pub fn from_sources(root: &Path, sources: Vec<(String, String)>) -> Self {
        Self {
            root: root.to_path_buf(),
            sources,
            front: OnceCell::new(),
        }
    }

    fn front(&self) -> &Front {
        self.front.get_or_init(|| {
            let mut front = Front {
                parsed: Vec::with_capacity(self.sources.len()),
                syntax: Vec::new(),
                first_unparsed: None,
            };
            for (file, text) in &self.sources {
                match front::parse_or_message(file, text, &mut front.syntax) {
                    Ok(p) => front.parsed.push(p),
                    Err(message) => {
                        let failed = || (file.clone(), message);
                        front.first_unparsed.get_or_insert_with(failed);
                    }
                }
            }
            front
        })
    }

    /// The parsed files; files that do not parse are left out ([`Program::syntax_errors`]).
    pub(super) fn parsed(&self) -> &[Parsed] {
        &self.front().parsed
    }

    /// The parsed files that are code: GPU shaders are compiled by their own pipeline.
    pub(super) fn code(&self) -> Vec<&Parsed> {
        self.parsed()
            .iter()
            .filter(|p| !project::is_shader(p))
            .collect()
    }

    /// The syntax errors of the files that do not parse.
    pub(super) fn syntax_errors(&self) -> &[Diagnostic] {
        &self.front().syntax
    }

    /// The result of a check of this program that found `found`.
    pub(super) fn checked(&self, found: Vec<Diagnostic>) -> Checked {
        Checked {
            report: Report::new("check", found),
            scope: Default::default(),
            sources: self.sources.iter().cloned().collect(),
        }
    }

    /// Every file as input of the effect pass, at its module path in the program. An error when the program has no
    /// file or a file does not parse.
    pub fn app_inputs(&self) -> Result<Vec<ParsedFile<'_>>> {
        if self.sources.is_empty() {
            bail!("no .wj files under {}", self.root.display());
        }
        if let Some((file, message)) = &self.front().first_unparsed {
            bail!("{file}: {message}");
        }
        Ok(effects::resolver_inputs(
            &self.root,
            &self.parsed().iter().collect::<Vec<_>>(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(texts: &[(&str, &str)]) -> Program {
        Program::from_sources(
            Path::new("p"),
            texts
                .iter()
                .map(|(f, t)| (f.to_string(), t.to_string()))
                .collect(),
        )
    }

    /// The effect pass borrows the program's ASTs, and dropping the program frees every one of them.
    #[test]
    fn the_effect_inputs_borrow_the_one_parse_and_dropping_the_program_frees_it() {
        let p = program(&[
            ("p/a.wj", "pub fn a() -> int {\n    1\n}\n"),
            ("p/b.wj", "pub fn b() -> int {\n    2\n}\n"),
        ]);
        let ledgers: Vec<_> = p
            .parsed()
            .iter()
            .flat_map(|f| f.program.owner().ledgers())
            .collect();
        let inputs = p.app_inputs().unwrap();
        assert!(inputs
            .iter()
            .zip(p.parsed())
            .all(|(i, f)| std::ptr::eq(i.program, &f.program)));
        let analysis = effects::analyze_project(Path::new("p"), inputs, false);
        assert_eq!(analysis.facts.fns.len(), 2);
        drop(analysis);
        assert_eq!(
            ledgers.iter().map(|l| l.freed()).collect::<Vec<_>>(),
            [0, 0]
        );
        drop(p);
        assert_eq!(
            ledgers.iter().map(|l| l.freed()).collect::<Vec<_>>(),
            [1, 1]
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_named() {
        let d = tempfile::tempdir().unwrap();
        let bad = d.path().join("latin1.wj");
        std::fs::write(&bad, b"fn f() { println(\"\xe9\") }\n").unwrap();
        let e = Program::at(d.path()).err().unwrap().to_string();
        let want = format!(
            "reading {}: stream did not contain valid UTF-8",
            bad.display()
        );
        assert_eq!(e, want);
    }

    /// A program with a file that does not parse has no effect inputs; the error is the file and the parser's message.
    #[test]
    fn a_syntax_error_names_the_file_and_what_the_parser_said() {
        let p = program(&[
            ("p/ok.wj", "fn ok() {\n}\n"),
            ("p/bad.wj", "fn bad( {\n}\n"),
        ]);
        let e = p.app_inputs().err().unwrap().to_string();
        assert!(e.starts_with("p/bad.wj: Expected parameter name"), "{e}");
        assert_eq!(p.syntax_errors().len(), 1);
        assert_eq!(p.parsed().len(), 1);
        assert_eq!(
            program(&[]).app_inputs().err().unwrap().to_string(),
            "no .wj files under p"
        );
    }
}
