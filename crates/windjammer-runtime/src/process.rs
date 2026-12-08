//! Process management
//!
//! Windjammer's `std::process` module maps to these functions.

use std::process::Command;

/// Run a command and return output
pub fn run(program: &str, args: &[String]) -> Result<String, String> {
    crate::caps::process(program);
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// Run a program with arguments and return its standard output (the same call as `run`)
pub fn run_with_args(program: &str, args: &[String]) -> Result<String, String> {
    run(program, args)
}

/// Run a program with arguments in the directory `dir` and return its standard output (this process keeps its own directory)
pub fn run_in_dir(dir: &str, program: &str, args: &[String]) -> Result<String, String> {
    crate::caps::process(program);
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// Run a command and return full output
pub fn run_with_output(program: &str, args: &[String]) -> Result<ProcessOutput, String> {
    crate::caps::process(program);
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;

    Ok(ProcessOutput {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

/// Run a command that shares this process's stdout, stderr and stdin; the result is its exit status
pub fn run_inherit(program: &str, args: &[String]) -> Result<i32, String> {
    crate::caps::process(program);
    let status = Command::new(program).args(args).status().map_err(|e| e.to_string())?;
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

/// Process output
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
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
            let result = run("echo", &["hello".to_string()]);
            assert!(result.is_ok());
            assert_eq!(result.unwrap().trim(), "hello");
        }
    }

    #[test]
    fn test_run_inherit_reports_the_exit_status() {
        #[cfg(unix)]
        {
            assert_eq!(run_inherit("sh", &["-c".to_string(), "exit 3".to_string()]), Ok(3));
            assert!(run_inherit("definitely-not-a-program-xyz", &[]).is_err());
        }
    }

    #[test]
    fn test_run_with_output() {
        #[cfg(unix)]
        {
            let result = run_with_output("echo", &["test".to_string()]);
            assert!(result.is_ok());
            let output = result.unwrap();
            assert_eq!(output.status, 0);
            assert_eq!(output.stdout.trim(), "test");
        }
    }
}
