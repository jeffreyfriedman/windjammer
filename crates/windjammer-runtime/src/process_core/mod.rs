//! `cap::Process::run`'s result mapping, one source shared by the compiled runtime (`cap.rs`) and the interpreter
//! (`src/interpreter/builtins/std_cap.rs`, which includes this file by `#[path]`). The capability check and the
//! spawn stay in each engine; what a finished child means for the caller is decided only here, so the two
//! engines cannot disagree: a child that exits 0 is `Ok(stdout)`, any other exit is `Err(stderr)`.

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
    use super::run_result;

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
