//! Process management
//!
//! Windjammer's `std::process` module maps to these functions.

use crate::process_core;
use std::process::Command;

/// What a finished child left behind. A child that exits non-zero is a finished child: its status, stdout and
/// stderr are all here. An `Err` means the program could not start or its output was not valid UTF-8, and says which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    /// Exit status (`-1` when a signal ended the child)
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// A child process under construction: `process::command(program, args)`, then `cwd`, then `run`.
#[derive(Debug, Clone)]
pub struct ProcessCommand {
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
}

/// Start describing a program to run. Nothing runs until `run`.
pub fn command(program: &str, args: &[String]) -> ProcessCommand {
    ProcessCommand {
        program: program.to_string(),
        args: args.to_vec(),
        cwd: None,
    }
}

impl ProcessCommand {
    /// Run the child in this directory (a relative path is relative to the program's working directory).
    pub fn cwd(mut self, dir: &str) -> Self {
        self.cwd = Some(dir.to_string());
        self
    }

    /// Run the child to completion and capture its status, stdout and stderr. `Err` when the program cannot start or
    /// when its stdout or stderr is not valid UTF-8; the text says which one and names the stream.
    pub fn run(self) -> Result<ProcessOutput, String> {
        crate::caps::process(&self.program);
        let here = match &self.cwd {
            Some(_) => Some(
                std::env::current_dir()
                    .map_err(|e| process_core::start_error(&self.program, e))?,
            ),
            None => None,
        };
        let mut cmd = Command::new(process_core::program_to_run(
            here.as_deref(),
            &self.program,
            &self.args,
        )?);
        if let (Some(here), Some(dir)) = (&here, &self.cwd) {
            cmd.current_dir(here.join(dir));
        }
        cmd.args(&self.args);
        let output = cmd
            .output()
            .map_err(|e| process_core::start_error(&self.program, e))?;
        let (stdout, stderr) =
            process_core::decode_output(&self.program, output.stdout, output.stderr)?;
        Ok(ProcessOutput {
            status: output.status.code().unwrap_or(-1),
            stdout,
            stderr,
        })
    }
}

/// Run a program with arguments (no shell) and capture its status, stdout and stderr.
pub fn run_with_args(program: &str, args: &[String]) -> Result<ProcessOutput, String> {
    command(program, args).run()
}

/// Run a command that shares this process's stdout, stderr and stdin; the result is its exit status
pub fn run_inherit(program: &str, args: &[String]) -> Result<i32, String> {
    crate::caps::process(program);
    let exe = process_core::program_to_run(None, program, args)?;
    let status = Command::new(exe)
        .args(args)
        .status()
        .map_err(|e| e.to_string())?;
    Ok(status.code().unwrap_or(-1))
}

/// Exit the current process
pub fn exit(code: i32) -> ! {
    #[cfg(target_arch = "wasm32")]
    panic!("process::exit({code}): a browser page has no process to exit");
    #[cfg(not(target_arch = "wasm32"))]
    std::process::exit(code);
}

/// Current process id (`int` in Windjammer).
pub fn pid() -> i64 {
    // wasm32-unknown-unknown has no process id (`process::id` panics there)
    #[cfg(target_arch = "wasm32")]
    return 0;
    #[cfg(not(target_arch = "wasm32"))]
    return std::process::id() as i64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pid_is_this_process() {
        assert_eq!(pid(), std::process::id() as i64);
        assert!(pid() > 0);
    }

    #[test]
    fn test_run_echo() {
        #[cfg(unix)]
        {
            let out = run_with_args("echo", &["hello".to_string()]).unwrap();
            assert_eq!(out.status, 0);
            assert_eq!(out.stdout.trim(), "hello");
        }
    }

    #[test]
    fn test_nonzero_exit_keeps_status_stdout_and_stderr() {
        #[cfg(unix)]
        {
            let out = run_with_args(
                "sh",
                &[
                    "-c".to_string(),
                    "echo out; echo err 1>&2; exit 1".to_string(),
                ],
            )
            .unwrap();
            assert_eq!(
                out,
                ProcessOutput {
                    status: 1,
                    stdout: "out\n".into(),
                    stderr: "err\n".into()
                }
            );
            assert!(run_with_args("definitely-not-a-program-xyz", &[])
                .unwrap_err()
                .starts_with("cannot start `definitely-not-a-program-xyz`: "));
        }
    }

    #[test]
    fn test_output_that_is_not_utf8_is_an_error_naming_the_stream() {
        #[cfg(unix)]
        for (script, stream) in [
            ("printf 'a\\377b'", "stdout"),
            ("printf 'a\\377b' >&2", "stderr"),
        ] {
            let err = run_with_args("sh", &["-c".to_string(), script.to_string()]).unwrap_err();
            assert_eq!(
                err,
                format!("{stream} of `sh` is not valid UTF-8: invalid utf-8 sequence of 1 bytes from index 1")
            );
        }
    }

    #[test]
    fn test_cwd_is_where_the_child_runs() {
        #[cfg(unix)]
        {
            let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            let out = command("pwd", &[])
                .cwd(dir.to_str().unwrap())
                .run()
                .unwrap();
            assert_eq!(out.stdout.trim(), dir.to_str().unwrap());
        }
    }

    #[test]
    fn test_run_inherit_reports_the_exit_status() {
        #[cfg(unix)]
        {
            assert_eq!(
                run_inherit("sh", &["-c".to_string(), "exit 3".to_string()]),
                Ok(3)
            );
            assert!(run_inherit("definitely-not-a-program-xyz", &[]).is_err());
        }
    }
}
