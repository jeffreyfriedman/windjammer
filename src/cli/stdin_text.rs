//! `wj run --stdin-text '<text>'`: the text is the program's standard input, interpreted or compiled. One shell-safe
//! line carries multi-line input, so an agent needs no redirect, pipe or extra Write call.
//!
//! The text accepts C-style escapes: `\n` `\t` `\r` `\\` `\'` `\"`, `\xNN` (two hex digits, one byte), `\NNN`
//! (one to three octal digits, one byte, at most `\377`) and `\u{H..}` (a Unicode scalar, written as UTF-8). Any other
//! backslash sequence is an error naming its byte offset. A literal `=`, `$`, `<` or `>` (which some agent permission
//! checks refuse inside a command) can be written `\x3d`, `\x24`, `\x3c`, `\x3e`.
//!
//! Like `--stdin-file`, the option is taken out of the command line and the same command runs again with the bytes as
//! stdin, so both engines see exactly the same input.
//!
//! The option may be repeated: the program then runs once per value, in order, and each run's output is one block headed
//! `=== input N ===` and closed by `=== input N: exit status K ===`; a last line lists every status and the exit status
//! is the first non-zero one (0 when all runs pass). An agent checks every example in one call. A `--compiled` (or
//! `--release`) run builds once and runs the binary once per input (`each_input`, `compiled_inputs`). One value prints
//! exactly what it always did: no headers.

use std::io::Write;

/// A bad escape: where (byte offset into the text) and why.
#[derive(Debug, PartialEq, Eq)]
pub struct EscapeError {
    pub offset: usize,
    pub message: String,
}

fn err<T>(offset: usize, message: impl Into<String>) -> Result<T, EscapeError> {
    Err(EscapeError { offset, message: message.into() })
}

/// Decode the escapes of `text` into the bytes of the input.
pub fn unescape(text: &str) -> Result<Vec<u8>, EscapeError> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let start = i;
        let Some(&c) = b.get(i + 1) else { return err(start, "a lone `\\` at the end of the text") };
        i += 2;
        match c {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'\\' | b'\'' | b'"' => out.push(c),
            b'x' => {
                let hex = b.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| if h.bytes().all(|d| d.is_ascii_hexdigit()) { u8::from_str_radix(h, 16).ok() } else { None }) {
                    Some(v) => out.push(v),
                    None => return err(start, "`\\x` needs exactly two hex digits (for example `\\x3d`)"),
                }
                i += 2;
            }
            b'0'..=b'7' => {
                let mut v = u32::from(c - b'0');
                let mut n = 1;
                while n < 3 && matches!(b.get(i), Some(b'0'..=b'7')) {
                    v = v * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    n += 1;
                }
                if v > 255 {
                    return err(start, "octal escape above `\\377`");
                }
                out.push(v as u8);
            }
            b'u' => {
                if b.get(i) != Some(&b'{') {
                    return err(start, "`\\u` needs braces: `\\u{1F600}`");
                }
                let Some(close) = b[i..].iter().position(|&d| d == b'}') else { return err(start, "`\\u{` is not closed by `}`") };
                let hex = &text[i + 1..i + close];
                if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|d| d.is_ascii_hexdigit()) {
                    return err(start, "`\\u{...}` holds one to six hex digits");
                }
                let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) else {
                    return err(start, "`\\u{...}` is not a Unicode scalar value");
                };
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                i += close + 1;
            }
            _ => {
                // report the whole (possibly multi-byte) character
                let ch = text[start + 1..].chars().next().unwrap_or('?');
                return err(start, format!("unknown escape `\\{ch}` (use \\n \\t \\r \\\\ \\' \\\" \\xNN \\NNN \\u{{...}})"));
            }
        }
    }
    Ok(out)
}

/// The value after the first `FLAG` before a `--`, and the command line without both.
fn take(args: &[String], flag: &str) -> Option<(String, Vec<String>)> {
    let i = args.iter().position(|a| a == flag)?;
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    if i >= end {
        return None;
    }
    let value = args.get(i + 1)?.clone();
    let mut rest = args.to_vec();
    rest.drain(i..=i + 1);
    Some((value, rest))
}

/// Every value of `FLAG` (`FLAG VALUE` or `FLAG=VALUE`) before a `--`, in order, and the command line without them.
fn take_all(args: &[String], flag: &str) -> (Vec<String>, Vec<String>) {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let eq = format!("{flag}=");
    let (mut values, mut rest) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if i < end && a == flag && i + 1 < args.len() {
            values.push(args[i + 1].clone());
            i += 2;
            continue;
        }
        if i < end {
            if let Some(v) = a.strip_prefix(&eq) {
                values.push(v.to_string());
                i += 1;
                continue;
            }
        }
        rest.push(a.clone());
        i += 1;
    }
    (values, rest)
}

/// How many `--stdin-text` values the command line gives (two or more: one run per value).
pub fn count(args: &[String]) -> usize {
    take_all(args, "--stdin-text").0.len()
}

/// `--stdin-text` on the command line: the exit status of the re-run(s) (or of the refusal); `None` when absent.
pub fn intercept(args: &[String]) -> Option<i32> {
    let (texts, rest) = take_all(args, "--stdin-text");
    if texts.is_empty() {
        return None;
    }
    if take(args, "--stdin-file").is_some() {
        crate::neprintln!(
            "error: --stdin-text and --stdin-file both give standard input: use one of them"
        );
        return Some(2);
    }
    let mut inputs = Vec::with_capacity(texts.len());
    for (n, text) in texts.iter().enumerate() {
        match unescape(text) {
            Ok(b) => inputs.push(b),
            Err(e) => {
                let which = if texts.len() > 1 { format!(" (input {})", n + 1) } else { String::new() };
                crate::neprintln!("error: --stdin-text{which}: {} (at byte {} of the text)", e.message, e.offset);
                return Some(2);
            }
        }
    }
    if inputs.len() == 1 {
        return Some(run_with_bytes(inputs.remove(0), &rest, None));
    }
    if is_compiled_run(&rest) {
        return Some(run_compiled_set(inputs, &rest));
    }
    Some(each_input_diagnosed_once(inputs, &rest))
}

/// The internal variable naming the directory of input files a compiled multi-input run reads (`compiled_inputs`).
const INPUTS_VAR: &str = "WJ_RUN_STDIN_SET";

/// `wj run --compiled` / `--release` (before the program's own arguments): built once, run once per input.
fn is_compiled_run(rest: &[String]) -> bool {
    let end = rest.iter().position(|a| a == "--").unwrap_or(rest.len());
    let opts = &rest[..end];
    opts.first().is_some_and(|v| v == "run") && opts.iter().any(|a| a == "--compiled" || a == "--release")
}

/// One child `wj run --compiled` with the inputs as numbered files; it builds once and runs `each_input` itself.
fn run_compiled_set(inputs: Vec<Vec<u8>>, rest: &[String]) -> i32 {
    let dir = match tempfile::TempDir::new() {
        Ok(d) => d,
        Err(e) => {
            crate::neprintln!("error: cannot hold the inputs: {e}");
            return 1;
        }
    };
    for (n, bytes) in inputs.iter().enumerate() {
        if let Err(e) = std::fs::write(dir.path().join(format!("{}", n + 1)), bytes) {
            crate::neprintln!("error: cannot hold the inputs: {e}");
            return 1;
        }
    }
    run_with_bytes(Vec::new(), rest, Some(dir.path()))
}

/// In the child of a compiled multi-input run: the inputs, in order; `None` in every other run.
pub fn compiled_inputs() -> Option<Vec<Vec<u8>>> {
    let dir = std::path::PathBuf::from(crate::toolchain::env::get(INPUTS_VAR).filter(|v| !v.is_empty())?);
    let mut inputs = Vec::new();
    while let Ok(bytes) = std::fs::read(dir.join(format!("{}", inputs.len() + 1))) {
        inputs.push(bytes);
    }
    Some(inputs)
}

/// Run once per input, in order: each run's output between `=== input N ===` and `=== input N: exit status K ===`,
/// then one line with every status. Returns the first non-zero status (0 when every run exited 0).
pub fn each_input(inputs: Vec<Vec<u8>>, mut run: impl FnMut(Vec<u8>) -> i32) -> i32 {
    let mut out = std::io::stdout();
    let mut codes = Vec::with_capacity(inputs.len());
    for (n, bytes) in inputs.into_iter().enumerate() {
        let _ = writeln!(out, "=== input {} ===", n + 1);
        let _ = out.flush();
        let code = run(bytes);
        let _ = std::io::stderr().flush();
        let _ = writeln!(out, "=== input {}: exit status {code} ===", n + 1);
        codes.push(code);
    }
    let list: Vec<String> = codes.iter().map(i32::to_string).collect();
    let _ = writeln!(out, "=== {} inputs: exit status {} ===", codes.len(), list.join(", "));
    let _ = out.flush();
    codes.into_iter().find(|&c| c != 0).unwrap_or(0)
}

/// `each_input` for children that print diagnostics: they are printed once, before `=== input 1 ===` (see
/// `stdin_diagnostics`); each run's own stdout and remaining stderr follow its marker.
fn each_input_diagnosed_once(inputs: Vec<Vec<u8>>, rest: &[String]) -> i32 {
    let agent = crate::cli::stdin_diagnostics::agent_layout(rest);
    let cwd = std::env::current_dir().ok().map(|d| d.to_string_lossy().to_string());
    let mut out = std::io::stdout();
    let mut codes = Vec::with_capacity(inputs.len());
    for (n, bytes) in inputs.into_iter().enumerate() {
        let (code, stdout, stderr) = run_captured(bytes, rest);
        let split = crate::cli::stdin_diagnostics::split(&String::from_utf8_lossy(&stderr), agent, cwd.as_deref());
        if n == 0 {
            crate::neprint!("{}", split.diagnostics);
        }
        let _ = std::io::stderr().flush();
        let _ = writeln!(out, "=== input {} ===", n + 1);
        let _ = out.write_all(&stdout);
        let _ = out.flush();
        crate::neprint!("{}", split.rest);
        let _ = std::io::stderr().flush();
        let _ = writeln!(out, "=== input {}: exit status {code} ===", n + 1);
        codes.push(code);
    }
    let list: Vec<String> = codes.iter().map(i32::to_string).collect();
    let _ = writeln!(out, "=== {} inputs: exit status {} ===", codes.len(), list.join(", "));
    let _ = out.flush();
    codes.into_iter().find(|&c| c != 0).unwrap_or(0)
}

/// Run `wj <rest>` with `bytes` as stdin and collect its exit status, stdout and stderr.
fn run_captured(bytes: Vec<u8>, rest: &[String]) -> (i32, Vec<u8>, Vec<u8>) {
    let Ok(exe) = std::env::current_exe() else { return (1, Vec::new(), Vec::new()) };
    let spawned = std::process::Command::new(exe)
        .args(rest)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return (1, Vec::new(), format!("error: cannot run wj: {e}\n").into_bytes()),
    };
    let feeder = child.stdin.take().map(|mut s| std::thread::spawn(move || {
        let _ = s.write_all(&bytes); // a program that stops reading early closes the pipe: not an error
    }));
    let out = child.wait_with_output();
    if let Some(f) = feeder {
        let _ = f.join();
    }
    match out {
        Ok(o) => (o.status.code().unwrap_or(1), o.stdout, o.stderr),
        Err(_) => (1, Vec::new(), Vec::new()),
    }
}

/// Write `bytes` to the child's stdin and wait (a compiled program built by `wj run`, or `wj` itself).
pub fn feed(mut cmd: std::process::Command, bytes: Vec<u8>) -> i32 {
    let mut child = match cmd.stdin(std::process::Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => {
            crate::neprintln!("error: cannot run the program: {e}");
            return 1;
        }
    };
    let feeder = child.stdin.take().map(|mut s| std::thread::spawn(move || {
        let _ = s.write_all(&bytes); // a program that stops reading early closes the pipe: not an error
    }));
    let status = child.wait();
    if let Some(f) = feeder {
        let _ = f.join();
    }
    status.map(|s| s.code().unwrap_or(1)).unwrap_or(1)
}

fn run_with_bytes(bytes: Vec<u8>, rest: &[String], inputs_dir: Option<&std::path::Path>) -> i32 {
    let Ok(exe) = std::env::current_exe() else { return 1 };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(rest);
    if let Some(dir) = inputs_dir {
        cmd.env(INPUTS_VAR, dir);
    }
    let spawned = cmd.stdin(std::process::Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            crate::neprintln!("error: cannot run wj: {e}");
            return 1;
        }
    };
    let feeder = child.stdin.take().map(|mut s| std::thread::spawn(move || {
        let _ = s.write_all(&bytes); // a program that stops reading early closes the pipe: not an error
    }));
    let status = child.wait();
    if let Some(f) = feeder {
        let _ = f.join();
    }
    status.map(|s| s.code().unwrap_or(1)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> Vec<u8> {
        unescape(s).unwrap()
    }

    #[test]
    fn plain_and_empty() {
        assert_eq!(ok(""), b"");
        assert_eq!(ok("abc def"), b"abc def");
    }

    #[test]
    fn simple_escapes() {
        assert_eq!(ok(r"a\nb\tc\rd"), b"a\nb\tc\rd");
        assert_eq!(ok(r#"\\ \' \""#), b"\\ ' \"");
    }

    #[test]
    fn hex_escapes() {
        assert_eq!(ok(r"\x3d\x24\x3c\x3E"), b"=$<>");
        assert_eq!(ok(r"\xff"), vec![0xff]);
        assert_eq!(ok(r"\x41B"), b"AB");
    }

    #[test]
    fn octal_escapes() {
        assert_eq!(ok(r"\0"), vec![0]);
        assert_eq!(ok(r"\75"), b"=");
        assert_eq!(ok(r"\075"), b"=");
        assert_eq!(ok(r"\377"), vec![255]);
        assert_eq!(ok(r"\1011"), b"A1", "at most three digits");
    }

    #[test]
    fn unicode_escapes_and_raw_utf8() {
        assert_eq!(ok(r"\u{3d}"), b"=");
        assert_eq!(ok(r"\u{e9}"), "é".as_bytes());
        assert_eq!(ok(r"\u{1F600}"), "😀".as_bytes());
        assert_eq!(ok("héllo ✓"), "héllo ✓".as_bytes());
    }

    #[test]
    fn invalid_escapes_name_the_offset() {
        assert_eq!(unescape(r"ab\q").unwrap_err().offset, 2);
        assert_eq!(unescape(r"a\").unwrap_err().offset, 1);
        assert_eq!(unescape(r"\x4").unwrap_err().offset, 0);
        assert_eq!(unescape(r"\xzz").unwrap_err().offset, 0);
        assert_eq!(unescape(r"\400").unwrap_err().offset, 0);
        assert_eq!(unescape(r"\u41").unwrap_err().offset, 0);
        assert_eq!(unescape(r"x\u{41").unwrap_err().offset, 1);
        assert_eq!(unescape(r"\u{}").unwrap_err().offset, 0);
        assert_eq!(unescape(r"\u{D800}").unwrap_err().offset, 0);
        assert_eq!(unescape(r"\u{1234567}").unwrap_err().offset, 0);
        assert_eq!(unescape(r"é\é").unwrap_err().offset, 2, "multi-byte character after the backslash");
    }

    #[test]
    fn option_is_taken_out_and_conflicts_are_refused() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(take(&v("run --stdin-text a m.wj"), "--stdin-text"), Some(("a".into(), v("run m.wj"))));
        assert_eq!(take(&v("run m.wj -- --stdin-text a"), "--stdin-text"), None);
        assert_eq!(intercept(&v("run --stdin-text a --stdin-file f m.wj")), Some(2));
        assert_eq!(intercept(&v("run --stdin-text a\\q m.wj")), Some(2));
        assert_eq!(intercept(&v("run m.wj")), None);
    }

    #[test]
    fn repeated_values_are_all_taken_in_order() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(take_all(&v("run --stdin-text a --stdin-text=b m.wj --stdin-text c"), "--stdin-text"), (v("a b c"), v("run m.wj")));
        assert_eq!(take_all(&v("run --stdin-text a m.wj -- --stdin-text b"), "--stdin-text"), (v("a"), v("run m.wj -- --stdin-text b")));
        assert_eq!(count(&v("run --stdin-text a --stdin-text b m.wj")), 2);
        assert!(is_compiled_run(&v("run --compiled m.wj")) && is_compiled_run(&v("run --release m.wj")));
        assert!(!is_compiled_run(&v("run --interpret m.wj -- --compiled")));
        assert_eq!(intercept(&v("run --stdin-text a --stdin-text b\\q m.wj")), Some(2), "a bad escape in any value refuses");
    }
}
