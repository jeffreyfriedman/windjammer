//! What Windows makes of a program string, decided the same way on every OS (pure, `std` only).
//!
//! A narrow `process` grant names one program. On Windows the string that is checked is not always the file that runs:
//! trailing dots and spaces are dropped by the Win32 path layer (`target.` and `target ` are `target`), a `.bat` or
//! `.cmd` file runs through `cmd.exe` (which reads `&`, `|`, `^`, `%VAR%` in its arguments), the standard library adds
//! only `.exe` to a name without an extension, and a bare name must be found on `PATH` and nowhere else (not the
//! current directory, not the directory of the running program). Everything here is a function of its arguments, so
//! the Mac and Linux test runs pin the same decisions that Windows makes.
//!
//! This file is included by `caps_core` (the grant) and by `process_core` (the spawn path): one source.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The last path component, with Windows' trailing dots and spaces removed.
fn trimmed_last_component(program: &str) -> &str {
    let last = program.rsplit(['/', '\\', ':']).next().unwrap_or(program);
    last.trim_end_matches(['.', ' '])
}

/// The program ends in a dot or a space: Windows runs the name without them, so the string is not its own file name.
pub fn has_tail_trap(program: &str) -> bool {
    program.ends_with(['.', ' '])
}

/// The extension of the last component (ASCII-lowercase), after Windows' trimming; `None` when it has none.
pub fn extension(program: &str) -> Option<String> {
    let name = trimmed_last_component(program);
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

/// A `.bat` or `.cmd` file: Windows runs it through `cmd.exe`.
pub fn is_batch(program: &str) -> bool {
    matches!(extension(program).as_deref(), Some("bat" | "cmd"))
}

/// `cmd` or `cmd.exe` (any case, any directory): the shell itself.
pub fn is_cmd_shell(program: &str) -> bool {
    let name = trimmed_last_component(program).to_ascii_lowercase();
    name == "cmd" || name == "cmd.exe"
}

/// An absolute path as Windows or Unix spells it, whichever OS checks it (`C:\x`, `\\server\x`, `/x`).
pub fn is_absolute_anywhere(program: &str) -> bool {
    let b = program.as_bytes();
    program.starts_with('/')
        || program.starts_with("\\\\")
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// Characters that `cmd.exe` reads as syntax (also inside double quotes: `%VAR%`, `^`, `"`), and line breaks.
const CMD_SYNTAX: [char; 12] = ['&', '|', '<', '>', '^', '%', '"', '!', '(', ')', '\n', '\r'];

/// Arguments for a program that `cmd.exe` interprets (a batch file, or the shell itself) may not contain anything it
/// would read as syntax. There is no quoting that is right for every batch file, so such an argument is refused,
/// never passed through.
pub fn check_cmd_args(program: &str, args: &[String]) -> Result<(), String> {
    if !(is_batch(program) || is_cmd_shell(program)) {
        return Ok(());
    }
    for a in args {
        if a.contains(CMD_SYNTAX) || a.contains('\0') {
            return Err(format!(
                "`{program}` is run by cmd.exe, which reads `& | < > ^ % \" ! ( )` and line breaks in arguments; refused: {a:?}"
            ));
        }
    }
    Ok(())
}

/// The first file of `name` on `path_var`, as Windows runs it: a name without an extension is `name.exe` (all the
/// standard library adds), a name with one is used as given. Only absolute directories count: an empty entry, `.` or any
/// relative one is the current directory in disguise. `is_file` answers whether a path is a file.
pub fn resolve_on_path(name: &str, path_var: &OsStr, is_file: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let file = if extension(name).is_some() && !name.ends_with(['.', ' ']) { name.to_string() } else { format!("{name}.exe") };
    std::env::split_paths(path_var).filter(|d| d.is_absolute()).map(|d| d.join(&file)).find(|c| is_file(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_program_shapes() {
        for p in ["a.bat", "A.CMD", "x/y/a.Bat", "a.bat.", "a.bat ", "C:\\t\\a.cmd.. "] {
            assert!(is_batch(p), "{p:?}");
        }
        for p in ["a.exe", "bat", "a.bat.exe", ".bat", "a"] {
            assert!(!is_batch(p), "{p:?}");
        }
        for p in ["cmd", "CMD.EXE", "C:\\Windows\\System32\\cmd.exe", "cmd.exe. "] {
            assert!(is_cmd_shell(p), "{p:?}");
        }
        assert!(!is_cmd_shell("cmdx") && !is_cmd_shell("my.cmd"));
        assert!(has_tail_trap("target.") && has_tail_trap("target ") && !has_tail_trap("target"));
    }

    #[test]
    fn cmd_syntax_in_an_argument_is_refused_for_batch_files_and_the_shell_only() {
        for prog in ["run.bat", "RUN.CMD", "cmd", "C:\\Windows\\System32\\cmd.exe"] {
            for bad in ["a&b", "a|b", "a^b", "%PATH%", "a\"b", "a\nb", "!x!", "(a)", "a>b"] {
                assert!(check_cmd_args(prog, &["ok".into(), bad.into()]).is_err(), "{prog} {bad:?}");
            }
            assert!(check_cmd_args(prog, &["plain-arg_1.txt".into()]).is_ok(), "{prog}");
        }
        assert!(check_cmd_args("tool.exe", &["a&b".into()]).is_ok());
    }

    #[test]
    fn a_name_is_found_on_path_only_and_never_in_the_current_directory() {
        let on = |files: &'static [&'static str]| move |p: &Path| files.iter().any(|f| p == Path::new(f));
        let path = |dirs: &[&str]| std::env::join_paths(dirs).unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        let abs = |s: &str| (if cfg!(windows) { format!("C:{s}") } else { s.to_string() }).replace('/', &sep.to_string());
        let (bin, tools) = (abs("/bin"), abs("/tools"));
        let in_bin = abs("/bin/t.exe");
        let files: &'static [&'static str] = Box::leak(vec![Box::leak(in_bin.clone().into_boxed_str()) as &'static str, "./t.exe", "t.exe"].into_boxed_slice());
        // the current directory is not on the path, however it is spelled
        assert_eq!(resolve_on_path("t", &path(&["", ".", "rel", &tools, &bin]), &on(files)), Some(PathBuf::from(&in_bin)));
        assert_eq!(resolve_on_path("t", &path(&["", ".", "rel"]), &on(files)), None);
        // `.exe` is added to a bare name; a name with an extension is not extended, and a trailing dot is not an extension
        assert_eq!(resolve_on_path("t.exe", &path(&[&bin]), &on(files)), Some(PathBuf::from(&in_bin)));
        assert_eq!(resolve_on_path("t.bat", &path(&[&bin]), &on(files)), None);
        assert_eq!(resolve_on_path("t.", &path(&[&bin]), &on(files)), None);
    }
}
