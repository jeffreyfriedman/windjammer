//! What a child process means for the program that ran it, one source shared by the compiled runtime (`process.rs`,
//! `cap.rs`) and the interpreter (`src/interpreter/builtins/std_sys.rs` and `std_cap.rs`, which include this file by
//! `#[path]`). The capability check and the spawn stay in each engine; the rest is decided only here, so the two
//! engines cannot disagree:
//! - a program that cannot start is an `Err` that says so;
//! - output that is not valid UTF-8 is an `Err` that names the stream: nothing is replaced;
//! - for `cap::Process::run`, a child that exits 0 is `Ok(stdout)` and any other exit is `Err(stderr)`.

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
    use super::{decode_output, run_result, start_error};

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
