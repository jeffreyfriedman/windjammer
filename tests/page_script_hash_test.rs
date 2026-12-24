// consumes: every tracked .html page
//! A page whose Content-Security-Policy allows scripts by hash runs only the scripts it names. When an inline script is
//! edited and its hash is not, the browser refuses the script and the page does nothing, with no error anywhere else.
//! This gate computes the hash of every inline script of every tracked page and compares it with the policy, both ways.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

const PLAYGROUND: &str = "docs/book/playground/ts-sandbox.html";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A page's text as the browser hashes it: the HTML parser turns CRLF into LF (a Windows checkout may have CRLF).
fn page(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}")).replace("\r\n", "\n")
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let at = tag.match_indices(name).map(|(i, _)| i).find(|i| tag[..*i].ends_with(char::is_whitespace) && tag[i + name.len()..].starts_with('='))?;
    let value = &tag[at + name.len() + 1..];
    match value.chars().next()? {
        q @ ('"' | '\'') => value[1..].split(q).next(),
        _ => value.split_whitespace().next(),
    }
}

/// The page's policies and the text of its inline scripts, in order. Comments are skipped.
fn policies_and_scripts(html: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut policies, mut scripts, mut rest) = (Vec::new(), Vec::new(), html);
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            rest = rest.split_once("-->").map_or("", |(_, r)| r);
            continue;
        }
        let Some((tag, after)) = rest.split_once('>') else { break };
        rest = after;
        let name = tag[1..].split(char::is_whitespace).next().unwrap_or("").to_ascii_lowercase();
        if name == "meta" && attribute(tag, "http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy")) {
            policies.extend(attribute(tag, "content"));
        }
        if name == "script" {
            let (body, after) = rest.split_once("</script>").expect("a script element that never ends");
            rest = after;
            // a data block (`application/json`) is not run, so no policy applies to it
            let runs = attribute(tag, "type").is_none_or(|t| ["", "module", "importmap", "text/javascript", "application/javascript"].contains(&t));
            if attribute(tag, "src").is_none() && runs {
                scripts.push(body);
            }
        }
    }
    (policies, scripts)
}

/// What the policy says about the page's inline scripts that is not so. Empty for a page without a policy.
fn disagreements(html: &str) -> Vec<String> {
    let (policies, scripts) = policies_and_scripts(html);
    let hashes: Vec<String> = scripts.iter().map(|s| format!("'sha256-{}'", STANDARD.encode(Sha256::digest(s)))).collect();
    let mut out = Vec::new();
    for policy in policies {
        let directive = |name: &str| policy.split(';').map(str::trim).find_map(|d| d.strip_prefix(name)?.strip_prefix(' '));
        let Some(sources) = directive("script-src").or_else(|| directive("default-src")) else { continue };
        let allowed: Vec<&str> = sources.split_whitespace().filter(|s| s.starts_with("'sha")).collect();
        let any_inline = allowed.is_empty() && sources.contains("'unsafe-inline'");
        for (i, h) in hashes.iter().enumerate().filter(|(_, h)| !any_inline && !allowed.contains(&h.as_str())) {
            out.push(format!("inline script {} is {h}, which the policy does not allow", i + 1));
        }
        for a in allowed.iter().filter(|a| !hashes.iter().any(|h| h == **a)) {
            out.push(format!("the policy allows {a}, which is no inline script of the page"));
        }
    }
    out
}

#[test]
fn every_page_allows_exactly_its_inline_scripts() {
    let o = Command::new("git").args(["ls-files", "-z", "--", "*.html"]).current_dir(root()).output().expect("git ls-files");
    assert!(o.status.success(), "git ls-files: {}", String::from_utf8_lossy(&o.stderr));
    let pages: Vec<String> = String::from_utf8(o.stdout).unwrap().split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect();
    assert!(pages.iter().any(|p| p == PLAYGROUND), "{PLAYGROUND} is not among the pages: {pages:?}");
    let wrong: Vec<String> = pages.iter().flat_map(|p| disagreements(&page(p)).into_iter().map(move |d| format!("{p}: {d}"))).collect();
    assert!(
        wrong.is_empty(),
        "{}\n= help: regenerate {PLAYGROUND} with `node docs/book/playground/build-ts-sandbox.mjs`; on another page, put the hash of the script in its policy",
        wrong.join("\n")
    );
}

/// The gate must see the page as it was broken on trunk (its hash was the one before an edit of the script), an edited
/// script, and an inline script on a page that allows none.
#[test]
fn a_hash_and_a_script_that_disagree_are_reported() {
    let good = page(PLAYGROUND);
    let (policies, scripts) = policies_and_scripts(&good);
    assert_eq!((policies.len(), scripts.len()), (1, 1), "one policy and one inline script");
    assert_eq!(disagreements(&good), Vec::<String>::new());

    let hash = format!("sha256-{}", STANDARD.encode(Sha256::digest(scripts[0])));
    let stale_hash = good.replace(&hash, "sha256-2Q+yzqpSJgtHcyAufE936YXNN0H8f8XJMdlRs6/tSwE=");
    let edited_script = good.replace("</script>", "// edited\n</script>");
    for (what, broken) in [("a stale hash", stale_hash), ("an edited script", edited_script)] {
        assert_ne!(broken, good, "{what} was not planted");
        assert_eq!(disagreements(&broken).len(), 2, "{what}: the script is not allowed, and the hash is no script's");
    }
    let none_allowed = r#"<meta http-equiv="Content-Security-Policy" content="script-src 'self'"><script src="a.js"></script><script>run()</script>"#;
    assert_eq!(disagreements(none_allowed).len(), 1);
    let no_policy = "<!-- <script>x</script> --><script>run()</script>";
    assert_eq!(disagreements(no_policy), Vec::<String>::new());
}
