//! Resource matching for grants: file paths, network hosts, environment names, program names.
//!
//! Pure functions plus filesystem canonicalization (symlinks, `..`). Used by [`super::grant::Grant`].

use std::path::{Component, Path, PathBuf};

/// Lexically normalize `p` against `base` (absolute result; `.` and `..` resolved without touching disk).
pub fn lexical_abs(p: &str, base: &Path) -> PathBuf {
    let raw = Path::new(p);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else if drive_relative(raw) {
        // Windows `C:x` / `C:..\x` (a drive with no root) names a path under that drive's current directory, which the
        // OS fills in when the file is opened and which need not be `base`. Resolve it the way the OS will
        // (`std::path::absolute`): joined to `base` it would lose its directory and its `..` would pop the bare
        // `C:` to nothing, so `C:..\secret.txt` matched `./**` and opened a file outside it (t-ab4db9).
        std::path::absolute(raw).unwrap_or_else(|_| raw.to_path_buf())
    } else {
        base.join(raw)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A Windows drive-relative path: a prefix (`C:`) not followed by a root (`\`). Never true on Unix (no prefixes).
fn drive_relative(p: &Path) -> bool {
    matches!(p.components().next(), Some(Component::Prefix(_))) && !p.has_root()
}

/// Resolve symlinks of the deepest existing ancestor and append the rest (the target may not exist yet).
pub fn canonical_abs(p: &str, base: &Path) -> PathBuf {
    let lex = lexical_abs(p, base);
    let mut existing = lex.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(&existing) {
            let mut out = c;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return out;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent().map(|p| p.to_path_buf())) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                existing = parent;
            }
            _ => return lex,
        }
    }
}

fn components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(fold_case(&s.to_string_lossy())),
            _ => None,
        })
        .collect()
}

/// Case folding for names on the case-insensitive file systems (macOS, Windows): ASCII letters only (t-49328f). Full
/// Unicode lowering maps the Kelvin sign U+212A to `k`, so a grant for `./k/**` would reach another directory. This is
/// stricter than NTFS and APFS, which also fold some non-ASCII letters: it can only deny more, so a non-ASCII name must
/// be spelled the way it is granted.
fn fold_case(s: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        s.to_ascii_lowercase()
    } else {
        s.to_string()
    }
}

/// Wildcard match of one path component: `*` matches any run of characters.
fn component_glob(pat: &str, s: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), s.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti] && p[pi] != '*') {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Does the absolute, canonical `path` fall inside the path pattern `pat` (relative to `base`)?
/// `dir/**` = `dir` and everything below it; `*` inside a component matches within that component;
/// anything else must match exactly. The pattern's non-glob prefix is canonicalized like the path.
pub fn path_matches(pat: &str, path: &Path, base: &Path) -> bool {
    path_matches_cached(pat, path, base, &mut |p, b| canonical_abs(p, b))
}

/// [`path_matches`] with the pattern's canonical prefix supplied by `canon` (a grant caches it: patterns do not change).
pub fn path_matches_cached(pat: &str, path: &Path, base: &Path, canon: &mut dyn FnMut(&str, &Path) -> PathBuf) -> bool {
    let segs: Vec<&str> = pat.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    let first_glob = segs.iter().position(|s| s.contains('*')).unwrap_or(segs.len());
    let abs_prefix = if pat.starts_with('/') { "/".to_string() } else { String::new() };
    let prefix_str = format!("{}{}", abs_prefix, segs[..first_glob].join("/"));
    let prefix = canon(if prefix_str.is_empty() { "." } else { &prefix_str }, base);
    let pc = components(&prefix);
    let tail = &segs[first_glob..];
    let target = components(path);
    if target.len() < pc.len() || target[..pc.len()] != pc[..] {
        return false;
    }
    let rest = &target[pc.len()..];
    if tail.is_empty() {
        return rest.is_empty();
    }
    let mut i = 0;
    for (k, seg) in tail.iter().enumerate() {
        if *seg == "**" {
            // `**` swallows the rest only when it is last; otherwise it matches any run of components
            if k == tail.len() - 1 {
                return true;
            }
            return (i..=rest.len()).any(|j| tail_matches(&tail[k + 1..], &rest[j..]));
        }
        if i >= rest.len() || !component_glob(&fold_case(seg), &rest[i]) {
            return false;
        }
        i += 1;
    }
    i == rest.len()
}

fn tail_matches(tail: &[&str], rest: &[String]) -> bool {
    if tail.is_empty() {
        return rest.is_empty();
    }
    if tail[0] == "**" {
        return (0..=rest.len()).any(|j| tail_matches(&tail[1..], &rest[j..]));
    }
    !rest.is_empty() && component_glob(&fold_case(tail[0]), &rest[0]) && tail_matches(&tail[1..], &rest[1..])
}

/// Split a URL or `host:port` address into (host, port, path-and-query). The host is lower-cased; userinfo is
/// dropped (the host is what follows the LAST `@` of the authority, so `http://api.example.com@evil.example/` is
/// `evil.example`). This is the ONE URL parser: the capability check and the interpreter's http client both use it,
/// so what is checked is what is connected to.
pub fn split_url(url: &str) -> Option<(String, Option<u16>, String)> {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
        None => (None, url),
    };
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let tail = &rest[end..];
    let path = if tail.starts_with('/') { tail.to_string() } else { format!("/{}", tail.trim_start_matches('\\')) };
    let hostport = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
        let (h, after) = stripped.split_once(']')?;
        (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse().ok()))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), p.parse().ok()),
            _ => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let port = port.or(match scheme.as_deref() {
        Some("http") => Some(80),
        Some("https") => Some(443),
        _ => None,
    });
    Some((host.trim_end_matches('.').to_ascii_lowercase(), port, path))
}

/// Host and port of a URL or `host:port` address (see [`split_url`]).
pub fn host_port(url: &str) -> Option<(String, Option<u16>)> {
    split_url(url).map(|(h, p, _)| (h, p))
}

/// Host pattern: `host`, `host:port`, `*.suffix[:port]`, `*`. No port in the pattern = any port.
pub fn host_matches(pat: &str, host: &str, port: Option<u16>) -> bool {
    if pat == "*" {
        return true;
    }
    let (ph, pp) = match pat.strip_prefix('[') {
        Some(s) => match s.split_once(']') {
            Some((h, after)) => (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok())),
            None => (pat.to_string(), None),
        },
        None => match pat.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h.to_string(), p.parse::<u16>().ok()),
            _ => (pat.to_string(), None),
        },
    };
    if let Some(pp) = pp {
        if port != Some(pp) {
            return false;
        }
    }
    let ph = ph.to_ascii_lowercase();
    match ph.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(suffix) && host.as_bytes()[host.len() - suffix.len() - 1] == b'.',
        None => ph == host,
    }
}

/// Name pattern: exact, `PREFIX*`, or `*`.
pub fn name_matches(pat: &str, name: &str) -> bool {
    match pat.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pat == name,
    }
}

/// Is `program` a path rather than a bare name that is looked up on PATH? `\` and `:` count on every OS: on Windows
/// `git\..\..\cmd.exe` and `C:cmd.exe` are paths, and a grant must decide the same way wherever it is checked. Elsewhere
/// this can only deny more (a glob such as `git*` no longer covers a file name with a backslash or a colon in it).
pub fn is_program_path(program: &str) -> bool {
    program.contains(['/', '\\', ':'])
}


/// Does the `process` grant pattern `pat` cover `program`, as Windows resolves it? Decided the same way on every OS
/// (`windows` only chooses whether path spellings are folded to ASCII lowercase, as NTFS does), so a Unix test run pins
/// what a Windows run decides (see `program.rs`).
/// - a path (`/`, `\`, `:` in it) is covered only by a path pattern that is the same absolute path once `.` and `..` are
///   resolved against `base`; a bare name never covers a path, and a glob never covers one;
/// - a `.bat` or `.cmd` file runs through `cmd.exe`: it is covered only by the exact absolute path, never by a bare name
///   or a glob, and a bare `x.bat` is covered by nothing (it would be found on `PATH`, not named);
/// - a name that ends in a dot or a space is another spelling of the name without them: only the exact same string covers it;
/// - any other bare name is covered by the name or by a `PREFIX*` glob.
pub fn program_covered(pat: &str, program: &str, base: &Path, windows: bool) -> bool {
    use super::program as p;
    let folded = |s: &str| if windows { s.to_ascii_lowercase() } else { s.to_string() };
    if is_program_path(program) {
        if !is_program_path(pat) || pat.ends_with('*') || (p::is_batch(program) && !p::is_absolute_anywhere(pat)) {
            return false;
        }
        if p::has_tail_trap(program) || p::has_tail_trap(pat) {
            return pat == program;
        }
        return folded(&lexical_abs(pat, base).to_string_lossy()) == folded(&lexical_abs(program, base).to_string_lossy());
    }
    if p::is_batch(program) {
        return false;
    }
    if p::has_tail_trap(program) {
        return pat == program;
    }
    name_matches(pat, program)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No Unicode case mapping in caps_core: it maps U+212A to `k` (t-49328f). Use `fold_case` or `to_ascii_lowercase`;
    /// the protected names have their own table (`protected_fold.txt`, t-8aec52).
    #[test]
    fn caps_core_has_no_unicode_lowercasing() {
        let needles = [concat!("to_low", "ercase"), concat!("to_upp", "ercase")];
        // this file is compiled into two crates: the runtime, and the compiler at the repository root
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = ["src/caps_core", "crates/windjammer-runtime/src/caps_core"]
            .map(|d| manifest_dir.join(d))
            .into_iter()
            .find(|d| d.is_dir())
            .expect("the caps_core sources");
        let mut hits = Vec::new();
        let mut files = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            for (i, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if needles.iter().any(|n| line.contains(n)) {
                    hits.push(format!("{}:{}", path.display(), i + 1));
                }
            }
        }
        assert!(
            files > 0,
            "no caps_core sources found under {}",
            dir.display()
        );
        assert!(
            hits.is_empty(),
            "Unicode case mapping in caps_core: {hits:?}"
        );
    }

    fn base() -> PathBuf {
        std::env::temp_dir().join("wj_scope_match_test_base")
    }

    /// t-49328f: only ASCII letters fold. The Kelvin sign (U+212A) is not `k`, in either the pattern or the path, on
    /// every OS; ASCII case still folds where the file system ignores case.
    #[test]
    fn case_folding_is_ascii_only() {
        let b = base();
        let kelvin = canonical_abs("./\u{212A}/x.txt", &b);
        assert!(!path_matches("./k/**", &kelvin, &b), "./k/** reached {}", kelvin.display());
        assert!(!path_matches("./\u{212A}/**", &canonical_abs("./k/x.txt", &b), &b));
        assert!(path_matches("./\u{212A}/**", &kelvin, &b));
        let upper = path_matches("./DATA/**", &canonical_abs("./data/x.txt", &b), &b);
        assert_eq!(upper, cfg!(any(target_os = "macos", target_os = "windows")));
        assert_eq!(fold_case("\u{212A}"), "\u{212A}");
    }

    #[test]
    fn dotdot_leaves_the_scope() {
        let b = base();
        let p = canonical_abs("./data/../secret.txt", &b);
        assert!(!path_matches("./data/**", &p, &b));
        assert!(path_matches("./data/**", &canonical_abs("./data/sub/x.json", &b), &b));
        assert!(path_matches("./data/**", &canonical_abs("./data", &b), &b));
    }

    #[test]
    fn exact_and_single_level_patterns() {
        let b = base();
        assert!(path_matches("./config.toml", &canonical_abs("config.toml", &b), &b));
        assert!(!path_matches("./config.toml", &canonical_abs("config.toml.bak", &b), &b));
        assert!(path_matches("./data/*.json", &canonical_abs("data/a.json", &b), &b));
        assert!(!path_matches("./data/*.json", &canonical_abs("data/sub/a.json", &b), &b));
        assert!(!path_matches("./data/*.json", &canonical_abs("data/a.txt", &b), &b));
        assert!(path_matches("./a/**/c.txt", &canonical_abs("a/x/y/c.txt", &b), &b));
        assert!(path_matches("./a/**/c.txt", &canonical_abs("a/c.txt", &b), &b));
    }

    /// Location-free: a grant resolves the same under /tmp, /private/tmp, the system temp dir (/var/folders on macOS)
    /// and in directories whose names start with `-` (the scratch trees of agent sessions), absolute or relative.
    #[test]
    fn grants_resolve_under_every_temp_root_and_dash_named_directories() {
        let mut roots = vec![std::env::temp_dir()];
        for r in ["/tmp", "/private/tmp"] {
            if Path::new(r).is_dir() {
                roots.push(PathBuf::from(r));
            }
        }
        for root in roots {
            let base = root.join(format!("-wj-grant-{}", std::process::id())).join("-Users-x").join("app");
            std::fs::create_dir_all(&base).unwrap();
            let out = canonical_abs("out.txt", &base);
            assert!(path_matches("./**", &out, &base), "{} under {}", out.display(), base.display());
            assert!(path_matches(&format!("{}/**", base.display()), &out, &base), "absolute grant {}", base.display());
            assert!(path_matches("./-sub/*.txt", &canonical_abs("-sub/a.txt", &base), &base));
            assert!(!path_matches("./**", &canonical_abs("../elsewhere.txt", &base), &base));
            let _ = std::fs::remove_dir_all(root.join(format!("-wj-grant-{}", std::process::id())));
        }
    }

    #[test]
    fn sibling_prefix_is_not_inside() {
        let b = base();
        assert!(!path_matches("./data/**", &canonical_abs("data2/x", &b), &b));
    }

    #[test]
    fn symlink_out_of_scope_is_followed() {
        let b = std::env::temp_dir().join(format!("wj_scope_symlink_{}", std::process::id()));
        std::fs::create_dir_all(b.join("data")).unwrap();
        std::fs::create_dir_all(b.join("outside")).unwrap();
        std::fs::write(b.join("outside/secret.txt"), "s").unwrap();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(b.join("outside"), b.join("data/link"));
            let p = canonical_abs("data/link/secret.txt", &b);
            assert!(!path_matches("./data/**", &p, &b), "symlink target {p:?} must be outside ./data");
        }
        std::fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn hosts_ports_and_userinfo() {
        assert_eq!(host_port("http://API.example.com/x"), Some(("api.example.com".into(), Some(80))));
        assert_eq!(host_port("https://api.example.com:8443/x"), Some(("api.example.com".into(), Some(8443))));
        assert_eq!(host_port("http://api.example.com@evil.example/"), Some(("evil.example".into(), Some(80))));
        assert_eq!(host_port("http://user:pw@evil.example:81/"), Some(("evil.example".into(), Some(81))));
        assert_eq!(host_port("http://[::1]:8080/"), Some(("::1".into(), Some(8080))));
        assert_eq!(host_port("127.0.0.1:8080"), Some(("127.0.0.1".into(), Some(8080))));
        assert_eq!(host_port("http://api.example.com./"), Some(("api.example.com".into(), Some(80))));
        assert_eq!(host_port("http://"), None);
    }

    #[test]
    fn split_url_keeps_checked_host_and_connect_host_equal() {
        // backslash ends the authority (browser rule): the host is what precedes it
        assert_eq!(split_url("http://api.example.com\\@evil.example/x").unwrap().0, "api.example.com");
        assert_eq!(split_url("http://evil.example#@api.example.com/").unwrap().0, "evil.example");
        assert_eq!(split_url("http://evil.example?h=api.example.com").unwrap().0, "evil.example");
        assert_eq!(split_url("http://a.example:8080/p?q=1").unwrap(), ("a.example".into(), Some(8080), "/p?q=1".into()));
        assert_eq!(split_url("http://a.example").unwrap().2, "/");
    }

    #[test]
    fn host_patterns() {
        assert!(host_matches("api.example.com", "api.example.com", Some(443)));
        assert!(!host_matches("api.example.com", "evil.api.example.com", Some(443)));
        assert!(host_matches("*.example.com", "a.example.com", None));
        assert!(!host_matches("*.example.com", "example.com", None));
        assert!(!host_matches("*.example.com", "badexample.com", None));
        assert!(host_matches("api.example.com:443", "api.example.com", Some(443)));
        assert!(!host_matches("api.example.com:443", "api.example.com", Some(80)));
        assert!(host_matches("*", "anything", None));
        assert!(host_matches("127.0.0.1", "127.0.0.1", Some(1)));
        assert!(!host_matches("127.0.0.1", "127.0.0.2", Some(1)));
    }

    #[test]
    fn program_grants_decide_as_windows_resolves() {
        let base = Path::new("/work");
        let cov = |pat: &str, prog: &str| program_covered(pat, prog, base, true);
        // names and globs
        assert!(cov("target", "target") && cov("tar*", "target") && cov("tar*", "target.exe"));
        // PATHEXT ordering and shims: a batch file is never a bare name's neighbor
        for prog in ["target.bat", "target.cmd", "TARGET.BAT", "target.cmd.", "target.bat "] {
            assert!(!cov("target", prog) && !cov("tar*", prog) && !cov(prog, prog), "{prog:?}");
        }
        // case and tail tricks: another spelling is another program unless it is the granted string itself
        assert!(!cov("target", "TARGET.EXE") && !cov("target", "target.") && !cov("target", "target ") && !cov("tar*", "target."));
        assert!(!cov("tar*", "target "));
        assert!(cov("target.", "target."));
        // paths: the same absolute path, not a name, not a glob, not a path that only starts alike
        assert!(cov("/opt/t/tool", "/opt/t/../t/./tool") && cov("/OPT/t/Tool", "/opt/T/tool"));
        assert!(!cov("tool", "/opt/t/tool") && !cov("/opt/t/*", "/opt/t/tool") && !cov("/opt/t/tool", "/opt/t/tool2"));
        assert!(!program_covered("/opt/t/Tool", "/opt/t/tool", base, false));
        // a batch file by path: only the exact absolute path
        assert!(cov("/opt/t/run.bat", "/opt/t/run.bat"));
        assert!(!cov("./run.bat", "./run.bat") && !cov("/opt/t/run.bat", "/opt/t/RUN.BAT.") && !cov("/opt/t/run.*", "/opt/t/run.bat"));
    }

    #[test]
    fn names_and_programs() {
        assert!(name_matches("AWS_*", "AWS_KEY"));
        assert!(!name_matches("AWS_*", "HOME"));
        for path in ["/usr/bin/git", "./git", "git/../sh", "git\\..\\..\\cmd.exe", ".\\git", "C:cmd.exe", "git /../bin/sh"] {
            assert!(is_program_path(path), "{path}");
        }
        for name in ["git", "git.exe", "git status", ""] {
            assert!(!is_program_path(name), "{name}");
        }
    }
}

/// t-ab4db9: a drive-relative path (`C:..\x`: a drive with no root) is resolved by Windows against that drive's
/// current directory, so its `..` leaves the working directory. The grant check must resolve it the same way, or a
/// `./**` grant would allow a file outside it.
#[cfg(all(test, windows))]
mod drive_relative_tests {
    use super::*;

    /// The working directory and its drive (`C:`), or `None` when it is a drive root (`..` cannot leave it) or not
    /// on a lettered drive.
    fn cwd_and_drive() -> Option<(PathBuf, String)> {
        let cwd = std::env::current_dir().ok()?;
        cwd.parent()?;
        match cwd.components().next()? {
            Component::Prefix(p) => match p.kind() {
                std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => {
                    Some((cwd.clone(), format!("{}:", d as char)))
                }
                _ => None,
            },
            _ => None,
        }
    }

    #[test]
    fn drive_relative_dotdot_leaves_the_scope() {
        let Some((cwd, drive)) = cwd_and_drive() else {
            eprintln!("skipped: working directory is a drive root or has no drive letter");
            return;
        };
        let escaped = format!("{drive}..\\wj_t_ab4db9_secret.txt");
        let p = canonical_abs(&escaped, &cwd);
        let (shown, under) = (p.display(), cwd.display());
        assert!(!path_matches("./**", &p, &cwd), "{escaped} resolved to {shown} and matched ./** under {under}");
        let parent = cwd.parent().unwrap().to_string_lossy().replace('\\', "/");
        assert!(path_matches(&format!("{parent}/*"), &p, &cwd), "{escaped} resolved to {shown}, not into {parent}");
    }

    #[test]
    fn drive_relative_inside_stays_in_scope() {
        let Some((cwd, drive)) = cwd_and_drive() else {
            eprintln!("skipped: working directory is a drive root or has no drive letter");
            return;
        };
        let inside = format!("{drive}sub\\x.txt");
        assert!(path_matches("./**", &canonical_abs(&inside, &cwd), &cwd));
    }
}
