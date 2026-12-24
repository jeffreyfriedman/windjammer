//! `wj.toml [capabilities]` -> [`Grant`]. The grant model itself is shared with the runtime (`core`); only the
//! TOML reading lives here, so the runtime needs no TOML parser.

use super::model::grant::{known_effect_names, Grant};
use super::model::kind::EffectKind;
use std::path::Path;

/// Build from the `[capabilities]` table. Unknown keys are an error (a typo must not silently deny).
pub fn from_table(table: &toml::value::Table, root: &Path) -> Result<Grant, String> {
    let mut g = Grant::sandbox(root);
    let mut flat: Vec<(String, &toml::Value)> = Vec::new();
    flatten("", table, &mut flat);
    for (key, val) in flat {
        match key.as_str() {
            "deny" => {
                for n in strings(&key, val)? {
                    g.deny(EffectKind::parse_builtin(&n).ok_or_else(|| format!("[capabilities] deny: unknown effect `{n}`"))?);
                }
            }
            "effects" => {
                for n in strings(&key, val)? {
                    g.allow_all(EffectKind::User(n));
                }
            }
            _ => {
                let kind = EffectKind::parse_builtin(&key)
                    .ok_or_else(|| format!("[capabilities]: unknown key `{key}` (known: {}, effects, deny)", known_effect_names()))?;
                match val {
                    toml::Value::Boolean(true) => g.allow_all(kind),
                    toml::Value::Boolean(false) => g.deny(kind),
                    _ => {
                        let pats = strings(&key, val)?;
                        if pats.is_empty() {
                            g.declare_empty(kind.clone());
                        }
                        for p in pats.iter().flat_map(|p| expand_temp(p)) {
                            g.allow(kind.clone(), &p);
                        }
                    }
                }
            }
        }
    }
    Ok(g)
}

/// `$TMP` at the start of a pattern is this run's system temp directory (`std::env::temp_dir()`): `/tmp` is not it on
/// macOS (`/var/folders/..`), so a grant that names `/tmp` alone is not location-free. The directory as named and as
/// resolved (`/var` is a link to `/private/var`) are both granted.
pub fn expand_temp(p: &str) -> Vec<String> {
    let Some(rest) = p.strip_prefix("$TMP").filter(|r| r.is_empty() || r.starts_with('/')) else { return vec![p.to_string()] };
    let named = std::env::temp_dir();
    let mut out = Vec::new();
    for dir in [named.clone(), std::fs::canonicalize(&named).unwrap_or(named)] {
        let s = format!("{}{rest}", dir.to_string_lossy().trim_end_matches('/'));
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Parse the `[capabilities]` table out of a whole `wj.toml` text. `Ok(None)` = the table is absent.
pub fn grant_from_manifest_text(text: &str, root: &Path) -> Result<Option<Grant>, String> {
    let doc: toml::Value = toml::from_str(text).map_err(|e| format!("wj.toml: {e}"))?;
    match doc.get("capabilities") {
        None => Ok(None),
        Some(toml::Value::Table(t)) => from_table(t, root).map(Some),
        Some(_) => Err("wj.toml: [capabilities] must be a table".to_string()),
    }
}

fn flatten<'a>(prefix: &str, t: &'a toml::value::Table, out: &mut Vec<(String, &'a toml::Value)>) {
    for (k, v) in t {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        if key == "dependencies" {
            continue; // per-dependency grants: see packages.rs
        }
        match v {
            toml::Value::Table(inner) => flatten(&key, inner, out),
            _ => out.push((key, v)),
        }
    }
}

fn strings(key: &str, v: &toml::Value) -> Result<Vec<String>, String> {
    match v {
        toml::Value::String(s) => Ok(vec![s.clone()]),
        toml::Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(str::to_string).ok_or_else(|| format!("[capabilities] {key}: expected strings")))
            .collect(),
        _ => Err(format!("[capabilities] {key}: expected a list of strings")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn root() -> PathBuf {
        std::env::current_dir().unwrap()
    }

    fn g(manifest: &str) -> Grant {
        grant_from_manifest_text(&format!("[capabilities]\n{manifest}"), &root()).unwrap().unwrap()
    }

    /// `$TMP/**` grants the system temp directory wherever it is (`/var/folders/..` on macOS), named or resolved, and
    /// nothing beside it.
    #[test]
    fn the_temp_token_grants_the_system_temp_directory_by_both_names() {
        let g = g("fs.write = [\"$TMP/**\"]");
        let named = std::env::temp_dir().join("wj-grant-probe/a.txt");
        assert!(g.check(&EffectKind::FsWrite, Some(&named.to_string_lossy())).is_ok(), "{}", named.display());
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(g.check(&EffectKind::FsWrite, Some(&dir.join("b.txt").to_string_lossy())).is_ok());
        assert!(g.check(&EffectKind::FsWrite, Some("/etc/hosts")).is_err());
        assert_eq!(expand_temp("$TMPDIR/x"), vec!["$TMPDIR/x".to_string()], "only the token itself expands");
    }

    /// Location-free gate: every tooling manifest under `scripts/` that grants scratch space under `/tmp` also grants the
    /// system temp directory, where `env::temp_dir()` puts scratch files (the drift gate's fuzz step was denied on macOS).
    #[test]
    fn tooling_grants_cover_the_system_temp_directory() {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut checked = 0;
        for dir in std::fs::read_dir(repo.join("scripts")).unwrap().flatten() {
            let manifest = dir.path().join("wj.toml");
            let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
            if !text.contains("\"/tmp/**\"") {
                continue;
            }
            let g = grant_from_manifest_text(&text, &dir.path()).unwrap().unwrap();
            let probe = std::env::temp_dir().join("wj-scratch-probe/out.txt");
            for p in [probe.clone(), std::fs::canonicalize(std::env::temp_dir()).unwrap().join("wj-scratch-probe/out.txt")] {
                assert!(g.check(&EffectKind::FsWrite, Some(&p.to_string_lossy())).is_ok(), "{} does not grant {}", manifest.display(), p.display());
                assert!(g.check(&EffectKind::FsRead, Some(&p.to_string_lossy())).is_ok(), "{} does not grant reading {}", manifest.display(), p.display());
            }
            checked += 1;
        }
        assert!(checked >= 2, "scripts/wj and scripts/book grant /tmp: {checked} manifests checked");
    }

    #[test]
    fn empty_table_grants_only_determinism_effects() {
        let g = g("");
        assert!(g.check(&EffectKind::Time, None).is_ok());
        assert!(g.check(&EffectKind::Random, None).is_ok());
        assert!(g.check(&EffectKind::Console, None).is_ok());
        let d = g.check(&EffectKind::FsRead, Some("/etc/hosts")).unwrap_err();
        assert_eq!(d.subject(), "fs.read(/etc/hosts)");
        assert!(!d.outside_scope);
        assert!(d.fix.contains("fs.read"), "{}", d.fix);
    }

    #[test]
    fn dotted_keys_nest_and_quoted_keys_work() {
        let a = g("net.connect = [\"api.example.com\"]");
        let b = g("\"net.connect\" = [\"api.example.com\"]");
        for g in [&a, &b] {
            assert!(g.check(&EffectKind::NetConnect, Some("http://api.example.com/x")).is_ok());
            let d = g.check(&EffectKind::NetConnect, Some("http://other.example/")).unwrap_err();
            assert_eq!(d.subject(), "net.connect(other.example)");
            assert!(d.outside_scope);
        }
    }

    #[test]
    fn deny_wins_over_default_and_allow() {
        let g = g("deny = [\"time\", \"fs.read\"]\nfs.read = [\"./**\"]");
        assert!(g.check(&EffectKind::Time, None).is_err());
        assert!(g.check(&EffectKind::FsRead, Some("./x")).is_err());
    }

    #[test]
    fn unknown_keys_are_errors() {
        let r = grant_from_manifest_text("[capabilities]\nnet.conect = [\"x\"]\n", &root());
        assert!(r.unwrap_err().contains("unknown key `net.conect`"));
    }

    #[test]
    fn userinfo_trick_does_not_pass_the_host_check() {
        let g = g("net.connect = [\"api.example.com\"]");
        assert!(g.check(&EffectKind::NetConnect, Some("http://api.example.com@evil.example/")).is_err());
    }

    #[test]
    fn fs_scope_and_display_are_relative_to_the_root() {
        let g = g("fs.read = [\"./data/**\"]");
        assert!(g.check(&EffectKind::FsRead, Some("./data/a.json")).is_ok());
        let d = g.check(&EffectKind::FsRead, Some("./data/../secret.txt")).unwrap_err();
        assert_eq!(d.subject(), "fs.read(./secret.txt)");
        assert!(d.outside_scope);
    }

    #[test]
    fn user_effects_and_flags() {
        let mut g = g("effects = [\"ledger.post\"]");
        assert!(g.check(&EffectKind::User("ledger.post".into()), None).is_ok());
        assert!(g.check(&EffectKind::User("other".into()), None).is_err());
        g.allow_flag("net.connect=*.github.com").unwrap();
        assert!(g.check(&EffectKind::NetConnect, Some("https://api.github.com/")).is_ok());
        assert!(g.allow_flag("net.conect=x").is_err());
    }

    #[test]
    fn narrowing_never_widens() {
        let g = g("net.connect = [\"api.example.com\", \"*.github.com\"]\nfs.read = [\"./data/**\"]");
        let n = g.derive_scope(&EffectKind::NetConnect, Some(&["api.example.com".to_string()])).unwrap();
        assert!(n.check(&EffectKind::NetConnect, Some("http://api.example.com/")).is_ok());
        assert!(n.check(&EffectKind::NetConnect, Some("http://x.github.com/")).is_err(), "narrowed away");
        assert!(g.derive_scope(&EffectKind::NetConnect, Some(&["evil.example".to_string()])).is_err(), "not covered by the parent");
        assert!(g.derive_scope(&EffectKind::NetConnect, Some(&["*".to_string()])).is_err(), "cannot widen to everything");
        assert!(g.derive_scope(&EffectKind::NetConnect, Some(&["*.github.com".to_string()])).is_ok(), "an existing pattern is fine");
        assert!(g.derive_scope(&EffectKind::FsRead, Some(&["./data/sub/**".to_string()])).is_ok(), "a sub-tree");
        assert!(g.derive_scope(&EffectKind::FsRead, Some(&["./**".to_string()])).is_err(), "the parent of the grant");
        assert!(g.derive_scope(&EffectKind::Process, None).is_err(), "an effect that is not granted cannot be minted");
    }

    #[test]
    fn process_grants_match_names_not_local_paths() {
        let g = g("process = [\"echo\", \"/usr/bin/git\"]");
        assert!(g.check(&EffectKind::Process, Some("echo")).is_ok());
        assert!(g.check(&EffectKind::Process, Some("./echo")).is_err());
        assert!(g.check(&EffectKind::Process, Some("/tmp/echo")).is_err());
        assert!(g.check(&EffectKind::Process, Some("/usr/bin/git")).is_ok());
        assert!(g.check(&EffectKind::Process, Some("git")).is_err());
        assert!(g.check(&EffectKind::Process, Some("sh")).is_err());
    }

    /// t-dfa8c1: the grant matches all of the program string that is executed, so nothing after a granted first word,
    /// and no Windows path spelling, borrows the grant. The denial names the whole program.
    #[test]
    fn process_grants_match_the_whole_program_that_is_executed() {
        let g = g("process = [\"echo\", \"git*\", \"/opt/my tools/run\"]");
        for ok in ["echo", "git", "git-lfs", "git.exe", "/opt/my tools/run"] {
            assert!(g.check(&EffectKind::Process, Some(ok)).is_ok(), "{ok}");
        }
        let denied = [
            "echo /../../bin/sh", "echo\t/../bin/sh", "echo ", " echo", "echo hi", "/opt/my", "",
            "git /../bin/sh", "git/../sh", "git\\..\\..\\cmd.exe", "git\\cmd.exe", ".\\git", "git:cmd.exe", "C:git",
        ];
        for bad in denied {
            let d = g.check(&EffectKind::Process, Some(bad)).expect_err(bad);
            assert_eq!(d.subject(), format!("process({bad})"));
        }
        assert!(g.derive_scope(&EffectKind::Process, Some(&["echo /../bin/sh".to_string()])).is_err(), "narrowing cannot widen");
    }

    #[test]
    fn manifest_and_sources_are_not_writable_through_globs() {
        let g = Grant::local_profile(&root());
        assert!(g.check(&EffectKind::FsWrite, Some("out.txt")).is_ok());
        assert!(g.check(&EffectKind::FsWrite, Some("wj.toml")).is_err());
        assert!(g.check(&EffectKind::FsWrite, Some("src/main.wj")).is_err());
        assert!(g.check(&EffectKind::FsRead, Some("wj.toml")).is_ok(), "reading is fine");
        let mut named = Grant::sandbox(&root());
        named.allow(EffectKind::FsWrite, "./src/gen.wj");
        assert!(named.check(&EffectKind::FsWrite, Some("src/gen.wj")).is_ok(), "named exactly");
    }

    #[test]
    fn a_pattern_that_spells_out_the_source_suffix_grants_generated_sources() {
        let mut gen = Grant::sandbox(&root());
        gen.allow(EffectKind::FsWrite, "./out/mutants/*.wj");
        assert!(gen.check(&EffectKind::FsWrite, Some("out/mutants/a__op.wj")).is_ok(), "`*.wj` says sources out loud");
        assert!(gen.check(&EffectKind::FsWrite, Some("out/mutants/a.txt")).is_err(), "other files stay outside the pattern");
        assert!(gen.check(&EffectKind::FsWrite, Some("src/main.wj")).is_err(), "other directories stay outside it");
        assert!(gen.check(&EffectKind::FsWrite, Some("wj.toml")).is_err(), "`*.wj` does not name manifests");
        let mut manifests = Grant::sandbox(&root());
        manifests.allow(EffectKind::FsWrite, "./out/**/wj.toml");
        assert!(manifests.check(&EffectKind::FsWrite, Some("out/proj/wj.toml")).is_ok(), "a last segment `wj.toml` says manifests out loud");
        assert!(manifests.check(&EffectKind::FsWrite, Some("out/proj/src/main.wj")).is_err(), "and nothing else");
        assert!(manifests.check(&EffectKind::FsWrite, Some("wj.toml")).is_err(), "outside the pattern");
        let mut broad = Grant::sandbox(&root());
        broad.allow(EffectKind::FsWrite, "./out/**");
        assert!(broad.check(&EffectKind::FsWrite, Some("out/mutants/a.wj")).is_err(), "`**` alone never reaches sources");
    }

    #[test]
    fn broad_patterns_and_near_misses_never_reach_protected_files() {
        let protected = ["wj.toml", "x.wj-capabilities.lock", "src/main.wj", "WJ.TOML", "SRC/Main.WJ"];
        for broad in ["./*", "./**", "./src/*", "./src/**", "./**/*", "./out/**/*"] {
            let mut g = Grant::sandbox(&root());
            g.allow(EffectKind::FsWrite, broad);
            for p in protected {
                assert!(g.check(&EffectKind::FsWrite, Some(p)).is_err(), "`{broad}` must not cover {p}");
            }
        }
        // a pattern that spells another protected suffix does not grant this one
        for (pat, p) in [("./*.wj", "wj.toml"), ("./*.wj", "x.wj-capabilities.lock"), ("./*.lock", "x.wj-capabilities.lock"), ("./**/wj.toml", "src/main.wj"), ("./*.toml", "wj.toml")] {
            let mut g = Grant::sandbox(&root());
            g.allow(EffectKind::FsWrite, pat);
            assert!(g.check(&EffectKind::FsWrite, Some(p)).is_err(), "`{pat}` must not cover {p}");
        }
        // spelled: the suffix in the last segment
        let mut lock = Grant::sandbox(&root());
        lock.allow(EffectKind::FsWrite, "./out/*.wj-capabilities.lock");
        assert!(lock.check(&EffectKind::FsWrite, Some("out/a.wj-capabilities.lock")).is_ok());
        assert!(lock.check(&EffectKind::FsWrite, Some("out/wj.toml")).is_err());
        // reading is never restricted by the protection
        let mut r = Grant::sandbox(&root());
        r.allow(EffectKind::FsRead, "./**");
        assert!(r.check(&EffectKind::FsRead, Some("wj.toml")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_swapped_behind_the_programs_back_is_noticed_within_the_cache_ttl() {
        let dir = std::env::temp_dir().join(format!("wj_ttl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "a").unwrap();
        std::fs::write(dir.join("b/f.txt"), "b").unwrap();
        std::os::unix::fs::symlink(dir.join("a"), dir.join("l")).unwrap();
        let mut g = Grant::sandbox(&dir);
        g.allow(EffectKind::FsRead, "./a/**");
        let through_link = dir.join("l/f.txt").to_string_lossy().to_string();
        assert!(g.check(&EffectKind::FsRead, Some(&through_link)).is_ok());
        assert!(g.check(&EffectKind::FsRead, Some(&through_link)).is_ok(), "served again, from the cache or not");
        // another process points the link at a directory outside the grant
        std::fs::remove_file(dir.join("l")).unwrap();
        std::os::unix::fs::symlink(dir.join("b"), dir.join("l")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(g.check(&EffectKind::FsRead, Some(&through_link)).is_err(), "a decision older than the TTL is made again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_profile_is_the_project_directory() {
        let g = Grant::local_profile(&root());
        assert!(g.check(&EffectKind::FsWrite, Some("out/x.txt")).is_ok());
        assert!(g.check(&EffectKind::FsRead, Some("/etc/hosts")).is_err());
        assert!(g.check(&EffectKind::NetConnect, Some("http://example.com/")).is_err());
        assert!(g.check(&EffectKind::EnvRead, Some("HOME")).is_err());
        assert!(g.check(&EffectKind::Process, Some("ls")).is_err());
    }
}
