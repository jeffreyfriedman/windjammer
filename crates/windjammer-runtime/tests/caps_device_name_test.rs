//! The device names programs use (`/dev/stdin`, `/dev/null`) open on every OS, also where the system has no such files.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const CHILD: &str = "WJ_TEST_DEVICE_CHILD";

fn read_device(name: &str) -> String {
    let mut s = String::new();
    windjammer_runtime::caps_core::grant::open_by_name(Path::new(name))
        .unwrap()
        .read_to_string(&mut s)
        .unwrap();
    s
}

#[test]
fn dev_null_reads_as_empty() {
    assert_eq!(read_device("/dev/null"), "");
}

/// The test runs itself again with a piped standard input; the child reads it through `/dev/stdin`.
#[test]
fn dev_stdin_reads_the_standard_input() {
    if std::env::var_os(CHILD).is_some() {
        assert_eq!(read_device("/dev/stdin"), "one\ntwo\n");
        println!("child read its input");
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "dev_stdin_reads_the_standard_input",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"one\ntwo\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("child read its input"),
        "{text}"
    );
}
