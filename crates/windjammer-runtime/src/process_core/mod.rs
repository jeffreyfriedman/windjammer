//! What a child process means for the program that ran it, one source shared by the compiled runtime (`process.rs`,
//! `cap.rs`) and the interpreter (`src/interpreter/builtins/std_sys.rs` and `std_cap.rs`, which include this file by
//! `#[path]`). The capability check and the spawn stay in each engine; the rest is decided only here, so the two
//! engines cannot disagree:
//! - a program that cannot start is an `Err` that says so;
//! - output that is not valid UTF-8 is an `Err` that names the stream: nothing is replaced;
//! - a program given as a relative path is the file that path names here, whatever directory the child starts in;
//! - for `cap::Process::run`, a child that exits 0 is `Ok(stdout)` and any other exit is `Err(stderr)`.

use std::path::{Path, PathBuf};

/// How Windows reads a program string (trailing dots, batch files, `PATH`-only lookup); one source with the grant.
#[path = "../caps_core/program.rs"]
pub mod program;

/// The file to execute for `program` when the child starts in another directory (`ProcessCommand::cwd`). A relative
/// path names a file under `here`, the running program's own directory. Unix would look it up in the child's directory
/// and Windows in the parent's, so a `process = ["./tool"]` grant would also cover the `./tool` of any directory
/// passed to `cwd`. A bare name is still looked up on PATH.
pub fn program_from(here: &Path, program: &str) -> PathBuf {
    if program.contains(std::path::is_separator) {
        here.join(program)
    } else {
        PathBuf::from(program)
    }
}

/// The one file to execute for `program`, and the check of its arguments, before anything starts. Every spawn goes
/// through here, so the file that runs is the file the grant decided on:
/// - on Windows a bare name is looked up on `PATH` here, in absolute directories only, and the absolute result is what
///   runs: the standard library would also try the directory of the running program, so a program planted beside it
///   could stand in for a granted name; a name that is not on `PATH` is an `Err`, never a bare name left to the OS;
/// - on Windows a path is made absolute, so the child's own working directory cannot change which file it names;
/// - on Windows a batch file or `cmd.exe` is refused any argument that `cmd.exe` would read as syntax (`program::check_cmd_args`);
/// - elsewhere the program is passed as it is (`program_from` for a path under `cwd`).
pub fn program_to_run(here: Option<&Path>, program: &str, args: &[String]) -> Result<PathBuf, String> {
    program_to_run_as(cfg!(windows), here, program, args, &std::env::var_os("PATH").unwrap_or_default())
}

/// `program_to_run` with the OS and `PATH` given, so every OS can test the Windows rules.
pub fn program_to_run_as(windows: bool, here: Option<&Path>, program: &str, args: &[String], path_var: &std::ffi::OsStr) -> Result<PathBuf, String> {
    let is_path = program.contains(['/', '\\', ':']);
    let named = match here {
        Some(h) => program_from(h, program),
        _ => PathBuf::from(program),
    };
    if !windows {
        return Ok(named);
    }
    program::check_cmd_args(program, args).map_err(|e| start_error(program, e))?;
    if is_path {
        return std::path::absolute(&named).map_err(|e| start_error(program, e));
    }
    program::resolve_on_path(program, path_var, &|p| p.is_file())
        .ok_or_else(|| start_error(program, "not found in any absolute directory of PATH"))
}

/// The `Err` of a program that could not start.
pub fn start_error(program: &str, why: impl std::fmt::Display) -> String {
    format!("cannot start `{program}`: {why}")
}

/// A finished child's stdout and stderr as strings. The first stream that is not valid UTF-8 (stdout before stderr)
/// is an `Err` naming that stream and the index of its first invalid byte.
pub fn decode_output(
    program: &str,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
) -> Result<(String, String), String> {
    let text = |stream: &str, bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .map_err(|e| format!("{stream} of `{program}` is not valid UTF-8: {e}"))
    };
    Ok((text("stdout", stdout)?, text("stderr", stderr)?))
}

/// Map a finished child (exit status, stdout, stderr) to the `Result<string, string>` std/cap.wj declares.
pub fn run_result(status: i32, stdout: String, stderr: String) -> Result<String, String> {
    if status == 0 {
        Ok(stdout)
    } else {
        Err(stderr)
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_output, program_from, run_result, start_error};
    use std::path::Path;

    #[test]
    fn a_relative_path_is_the_file_it_names_here() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(program_from(&here, "./tool"), here.join("./tool"));
        assert_eq!(program_from(&here, "bin/tool"), here.join("bin/tool"));
        assert_eq!(program_from(&here, "tool"), Path::new("tool"), "a name");
        let absolute = here.join("tool");
        assert_eq!(
            program_from(Path::new("elsewhere"), absolute.to_str().unwrap()),
            absolute
        );
    }

    #[test]
    fn output_that_is_not_utf8_is_an_error_naming_the_stream() {
        let bad = || b"a\xffb".to_vec();
        assert_eq!(
            decode_output("p", "é".into(), "w".into()),
            Ok(("é".to_string(), "w".to_string()))
        );
        assert_eq!(
            decode_output("p", bad(), b"w".to_vec()).unwrap_err(),
            "stdout of `p` is not valid UTF-8: invalid utf-8 sequence of 1 bytes from index 1"
        );
        assert_eq!(
            decode_output("p", b"o".to_vec(), bad()).unwrap_err(),
            "stderr of `p` is not valid UTF-8: invalid utf-8 sequence of 1 bytes from index 1"
        );
        assert!(decode_output("p", bad(), bad())
            .unwrap_err()
            .starts_with("stdout of"));
    }

    #[test]
    fn a_program_that_cannot_start_says_so() {
        assert_eq!(
            start_error("p", "no such file"),
            "cannot start `p`: no such file"
        );
    }

    #[test]
    fn zero_exit_is_stdout_and_nonzero_is_stderr() {
        assert_eq!(
            run_result(0, "hi\n".into(), "w".into()),
            Ok("hi\n".to_string())
        );
        assert_eq!(
            run_result(3, "out".into(), "err".into()),
            Err("err".to_string())
        );
    }
}
