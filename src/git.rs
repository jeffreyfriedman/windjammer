//! The one place a git child process is built.
//!
//! Git for Windows does not read a verbatim path (`\\?\C:\dir`, what `canonicalize` returns): `--git-dir` with it
//! finds no repository (config falls back to the global one and prints nothing), `rev-parse` says "not a git
//! repository", and `clone` cannot open `HEAD`. Every path that reaches git therefore goes through
//! [`crate::platform::git_arg`], which rewrites a verbatim drive path (`\\?\C:\dir` to `C:\dir`) and a verbatim UNC
//! path (`\\?\UNC\host\share\dir` to `\\host\share\dir`) on Windows and is the identity on every other OS.
//!
//! [`GitCommand`] applies it to every argument and to the working directory, so a call site passes whatever path it
//! holds and never patches it. Everything else (urls, options, revisions) is passed as it is, and the project root
//! stays verbatim inside the compiler. No code outside this module may start git itself
//! (gate: tests/git_spawn_gate_test.rs).
//!
//! Who hands git a verbatim root: `wj run --interpret` (interpreter/deps.rs `dependency_sources` roots the
//! dependency graph at module_system/project.rs `find_manifest_dir`, which canonicalizes). `wj check` does not:
//! check/project.rs and check/effects.rs find the root with project_paths.rs `manifest_path`, which walks up from
//! the given path without canonicalizing, and pass it to check/dep_sources.rs `load` -> `resolve`.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// A `git` child process whose path arguments and working directory are in a form git can read on every OS.
pub struct GitCommand(Command);

/// `git` with the given arguments, run in `dir` (or the current directory).
pub fn command<I, S>(args: I, dir: Option<&Path>) -> GitCommand
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    command_with("git", args, dir)
}

/// `git` with no arguments yet; add them with [`GitCommand::arg`] and [`GitCommand::args`].
pub fn new() -> GitCommand {
    command(std::iter::empty::<&str>(), None)
}

/// Like [`command`] with another program name or path for git (a test names a program that does not exist).
pub fn command_with<I, S>(program: &str, args: I, dir: Option<&Path>) -> GitCommand
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut c = GitCommand(Command::new(program));
    if let Some(d) = dir {
        c.current_dir(d);
    }
    c.args(args);
    c
}

impl GitCommand {
    pub fn arg(&mut self, a: impl AsRef<OsStr>) -> &mut Self {
        self.0.arg(crate::platform::git_arg(a.as_ref()));
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for a in args {
            self.arg(a);
        }
        self
    }

    pub fn current_dir(&mut self, d: impl AsRef<Path>) -> &mut Self {
        self.0.current_dir(crate::platform::git_arg(d.as_ref().as_os_str()));
        self
    }

    pub fn env_remove(&mut self, k: impl AsRef<OsStr>) -> &mut Self {
        self.0.env_remove(k);
        self
    }

    pub fn stdin(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.0.stdin(s);
        self
    }

    pub fn stdout(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.0.stdout(s);
        self
    }

    pub fn stderr(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.0.stderr(s);
        self
    }

    pub fn output(&mut self) -> std::io::Result<Output> {
        self.0.output()
    }

    pub fn status(&mut self) -> std::io::Result<ExitStatus> {
        self.0.status()
    }

    pub fn spawn(&mut self) -> std::io::Result<Child> {
        self.0.spawn()
    }

    /// Inspection of what a call site built, for unit tests only (no driver needs it; compiled out of the library).
    #[cfg(test)]
    pub fn get_args(&self) -> std::process::CommandArgs<'_> {
        self.0.get_args()
    }

    #[cfg(test)]
    pub fn get_current_dir(&self) -> Option<&Path> {
        self.0.get_current_dir()
    }

    #[cfg(test)]
    pub fn get_envs(&self) -> std::process::CommandEnvs<'_> {
        self.0.get_envs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arguments git is started with (the working directory is checked apart).
    fn built(args: &[&str]) -> Vec<String> {
        command(args, None).get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn arguments_and_the_working_directory_are_added_in_order() {
        let c = command(["-C"], Some(Path::new("w")));
        assert_eq!(c.get_current_dir(), Some(Path::new("w")));
        let mut c = command(["status"], None);
        c.arg("--short").args(["--", "p"]);
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["status", "--short", "--", "p"]);
    }

    #[test]
    fn arguments_that_are_not_verbatim_paths_are_untouched_on_every_os() {
        let same = ["file:///C:/a/b", "--quiet", "-c", "protocol.file.allow=always", r"C:\x", "rel/dir", r"\\host\share\r.git", r"\\?\pipe\x", r"\\?\C:", "/usr/lib"];
        assert_eq!(built(&same), same);
    }

    #[cfg(windows)]
    #[test]
    fn git_gets_the_plain_form_of_a_verbatim_drive_path() {
        assert_eq!(built(&["--git-dir", r"\\?\C:\x\y.git", "config"]), ["--git-dir", r"C:\x\y.git", "config"]);
        let c = command(["-C"], Some(Path::new(r"\\?\D:\w")));
        assert_eq!(c.get_current_dir(), Some(Path::new(r"D:\w")));
        let mut c = command(["status"], None);
        c.arg(r"\\?\C:\later");
        assert_eq!(c.get_args().last(), Some(OsStr::new(r"C:\later")));
    }

    #[cfg(windows)]
    #[test]
    fn git_gets_the_unc_form_of_a_verbatim_unc_path() {
        assert_eq!(built(&["--git-dir", r"\\?\UNC\host\share\r.git"]), ["--git-dir", r"\\host\share\r.git"]);
        assert_eq!(built(&[r"\\?\unc\host\share"]), [r"\\host\share"]);
        let c = command(["-C"], Some(Path::new(r"\\?\UNC\host\share\w")));
        assert_eq!(c.get_current_dir(), Some(Path::new(r"\\host\share\w")));
    }
}
