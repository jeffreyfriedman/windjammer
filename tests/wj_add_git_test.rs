//! `wj add --git URL [--rev SHA | --branch NAME]`: the written TOML and the flag conflicts.

#[allow(dead_code)]
#[path = "../src/bin/wj_cli_args.rs"]
mod wj_cli_args;

use clap::{CommandFactory, Parser};
use windjammer::cli::add::build_spec;
use windjammer::config::{DependencySpec, WjConfig};

fn toml_of(spec: DependencySpec) -> String {
    let mut c = WjConfig::default();
    c.add_dependency("lib".into(), spec);
    toml::to_string_pretty(&c).unwrap()
}

fn parse(args: &[&str]) -> Result<wj_cli_args::Cli, clap::Error> {
    let mut v = vec!["wj", "add", "lib"];
    v.extend_from_slice(args);
    wj_cli_args::Cli::try_parse_from(v)
}

#[test]
fn wj_add_git_rev_writes_git_and_rev() {
    let t = toml_of(build_spec(None, None, None, Some("https://x/y.git"), Some("abc123"), None).unwrap());
    assert!(t.contains("git = \"https://x/y.git\"") && t.contains("rev = \"abc123\""), "{t}");
    assert!(!t.contains("branch"), "{t}");
}

#[test]
fn wj_add_git_branch_writes_branch() {
    let t = toml_of(build_spec(None, None, None, Some("https://x/y.git"), None, Some("dev")).unwrap());
    assert!(t.contains("branch = \"dev\"") && !t.contains("rev"), "{t}");
}

#[test]
fn wj_add_git_plain_url_only() {
    let t = toml_of(build_spec(None, None, None, Some("https://x/y.git"), None, None).unwrap());
    assert!(t.contains("git = \"https://x/y.git\"") && !t.contains("rev") && !t.contains("branch"), "{t}");
}

#[test]
fn wj_add_git_rev_and_branch_conflict() {
    assert!(build_spec(None, None, None, Some("u"), Some("a"), Some("b")).unwrap_err().to_string().contains("cannot be used together"));
    let e = parse(&["--git", "u", "--rev", "a", "--branch", "b"]).err().expect("clap must refuse");
    assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict, "{e}");
}

#[test]
fn wj_add_git_rev_or_branch_require_git() {
    assert!(build_spec(None, None, None, None, Some("a"), None).unwrap_err().to_string().contains("need --git"));
    assert!(build_spec(None, None, None, None, None, Some("b")).unwrap_err().to_string().contains("need --git"));
    for f in [["--rev", "a"], ["--branch", "b"]] {
        let e = parse(&f).err().expect("clap must refuse");
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument, "{e}");
    }
    let _ = wj_cli_args::Cli::command();
}

#[test]
fn wj_add_git_and_path_conflict() {
    assert!(build_spec(None, None, Some("p"), Some("u"), None, None).is_err());
    assert!(parse(&["--git", "u", "--path", "p"]).is_err());
}
