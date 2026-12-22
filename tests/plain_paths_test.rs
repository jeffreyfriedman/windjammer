//! `tests/common/plain_paths.rs` on Windows-shaped, UNC and Unix paths. The functions are pure text, so every case runs
//! on every OS. `git` is the independent reader of the URLs. A scan keeps test code from writing `file://` URLs by hand.

#[path = "common/plain_paths.rs"]
mod plain_paths;
#[path = "common/scratch.rs"]
mod scratch;

use plain_paths::{file_url, plain};
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

fn plain_text(s: &str) -> String {
    plain(PathBuf::from(s)).to_str().unwrap().to_string()
}

#[test]
fn a_verbatim_drive_or_share_path_loses_its_prefix() {
    for (verbatim, want) in [
        (
            r"\\?\C:\Users\RUNNER~1\AppData\Local\Temp\wj-x-1-0",
            r"C:\Users\RUNNER~1\AppData\Local\Temp\wj-x-1-0",
        ),
        (r"\\?\d:\a b\.git\Ä", r"d:\a b\.git\Ä"),
        (r"\\?\C:\", r"C:\"),
        (
            r"\\?\C:\console\com10\nul-1\lpt",
            r"C:\console\com10\nul-1\lpt",
        ),
        (r"\\?\UNC\host\share\dir", r"\\host\share\dir"),
        (r"\\?\UNC\wsl.localhost\C$", r"\\wsl.localhost\C$"),
    ] {
        assert_eq!(plain_text(verbatim), want);
    }
}

/// Without the prefix these would name another file, or none.
#[test]
fn a_path_that_needs_its_verbatim_prefix_keeps_it() {
    let long = format!(r"\\?\C:\{}", "a".repeat(257)); // 260 units plain
    for keep in [
        r"\\?\C:",
        r"\\?\C:rel",
        r"\\?\C:/a",
        r"\\?\C:\a.",
        r"\\?\C:\a \b",
        r"\\?\C:\a\..\b",
        r"\\?\C:\a\\b",
        r"\\?\C:\a/b",
        r"\\?\C:\a:stream",
        r"\\?\C:\NUL",
        r"\\?\C:\x\con.txt",
        r"\\?\C:\Com1 .log",
        r"\\?\C:\lpt²",
        r"\\?\UNC\host",
        r"\\?\UNC\host\",
        r"\\?\UNC\\share",
        r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\x",
        r"\\?\é:\x",
        &long,
    ] {
        assert_eq!(plain_text(keep), keep);
    }
    let fits = format!(r"\\?\C:\{}", "a".repeat(256));
    assert_eq!(plain_text(&fits), fits[4..]);
}

#[test]
fn a_path_without_the_prefix_stays_as_it_is() {
    for same in [
        r"C:\work",
        r"\\host\share\x",
        r"\\.\pipe\x",
        "/usr/lib",
        "rel/x",
        r"rel\x",
        "",
    ] {
        assert_eq!(plain_text(same), same);
    }
}

#[test]
fn a_file_url_has_the_form_git_reads_on_each_os() {
    for (path, want) in [
        ("/tmp/wj-x-1-0", "file:///tmp/wj-x-1-0"),
        (
            r"C:\Users\RUNNER~1\Temp\x",
            "file:///C:/Users/RUNNER~1/Temp/x",
        ),
        (r"\\?\C:\Temp\x", "file:///C:/Temp/x"),
        (r"C:\Temp/lib", "file:///C:/Temp/lib"),
        (r"\\host\share\x", "file://host/share/x"),
        (r"\\?\UNC\host\share\x", "file://host/share/x"),
        ("/tmp/a b#c?d%41", "file:///tmp/a%20b%23c%3Fd%2541"),
        (r"C:\Jane Doe\é", "file:///C:/Jane%20Doe/%C3%A9"),
        (r"/tmp/a\b", "file:///tmp/a%5Cb"),
    ] {
        assert_eq!(file_url(Path::new(path)), want, "{path}");
    }
}

#[test]
fn a_path_that_no_file_url_names_is_refused() {
    for bad in ["rel/x", "", r"\x", r"C:rel", r"\\?\C:\a.", r"\\.\pipe\x"] {
        assert!(
            std::panic::catch_unwind(|| file_url(Path::new(bad))).is_err(),
            "{bad} got a URL"
        );
    }
}

/// On Windows `Scratch` starts from a verbatim path; everywhere it hands out a canonical, plain one.
#[test]
fn a_scratch_path_is_canonical_and_never_verbatim() {
    let d = Scratch::new("plain-path");
    assert!(d.is_absolute() && d.is_dir(), "{}", d.display());
    assert!(!d.to_str().unwrap().starts_with(r"\\?\"), "{}", d.display());
    assert_eq!(
        d.canonicalize().unwrap(),
        d.join(".").canonicalize().unwrap()
    );
    assert_eq!(plain(d.canonicalize().unwrap()), d.path());
}

/// The real reader: git opens a repository through the URL, under a directory name full of URL syntax.
#[test]
fn git_reads_a_repository_through_its_file_url() {
    let d = Scratch::new("file-url");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .current_dir(d.path())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let name = "a b#1 100%41 é";
    git(&["init", "-q", name]);
    git(&["-C", name, "commit", "-q", "--allow-empty", "-m", "one"]);
    let head = git(&["-C", name, "rev-parse", "HEAD"]);
    git(&[
        "clone",
        "-q",
        "--depth",
        "1",
        &file_url(&d.join(name)),
        "clone",
    ]);
    assert_eq!(git(&["-C", "clone", "rev-parse", "HEAD"]), head);
}

// ---------------------------------------------------------------------------------------------
// Class gate: one place builds file:// URLs from paths
// ---------------------------------------------------------------------------------------------

/// Lines that format a path straight into a `file://` URL. A fixed or numbered document URI (`file:///test1.wj`) is not one.
fn hand_built_urls(text: &str) -> Vec<usize> {
    let formats_a_path = |l: &str| ["\"file://{", "\"file:///{"].iter().any(|p| l.contains(p));
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim_start().starts_with("//") && formats_a_path(l))
        .map(|(i, _)| i + 1)
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .flatten()
    {
        let p = e.path();
        if p.is_dir() {
            if e.file_name() != "target" {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_code_builds_a_file_url_by_hand() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "crates"] {
        rust_files(&root.join(dir), &mut files);
    }
    assert!(
        files.len() > 500,
        "only {} files scanned: the gate would be vacuous",
        files.len()
    );
    let this = root.join("tests/plain_paths_test.rs"); // holds the planted lines below
    let mut found = Vec::new();
    for f in files.iter().filter(|f| **f != this) {
        let text = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        found.extend(
            hand_built_urls(&text)
                .into_iter()
                .map(|n| format!("{}:{n}", f.display())),
        );
    }
    assert!(
        found.is_empty(),
        "use file_url (tests/common/plain_paths.rs), which is right on every OS:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_url_scan_sees_planted_lines() {
    assert_eq!(hand_built_urls("let a = 1;\nlet u = format!(\"file://{}\", p.display());\nlet v = format!(\"file:///{lib}\");\n"), [2, 3]);
    assert!(hand_built_urls(
        "// format!(\"file://{}\", p)\nformat!(\"file:///test{}.wj\", i)\nf(\"file:///x\")\n"
    )
    .is_empty());
}
