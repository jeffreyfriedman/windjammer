//! Executing a single fence: parse/analyze/lint/interpret Windjammer, or run a shell script in a sandbox.

use std::path::Path;

pub use windjammer::doctest::check::check_wj;

/// Run a `sh,verify` fence: lines starting `$ ` are commands (run with `sh -c` in a fresh temp dir
/// whose PATH starts with the directory of `wj_bin`); other lines are expected output lines, each
/// of which must appear, in order, in the combined output of the preceding command. A command with a
/// `<<'EOF'` here-document continues until its terminator line (so fences can create their input files).
/// The output is compared after `normalize_scratch`: the temp dir reads as `<fence>` (see `SCRATCH_TOKEN`).
pub fn run_sh(body: &str, wj_bin: &Path) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = format!("{}:{}", wj_bin.parent().unwrap().display(), std::env::var("PATH").unwrap_or_default());
    let mut cmds: Vec<(String, Vec<String>)> = Vec::new();
    let mut heredoc: Option<String> = None; // terminator of an open `<<'EOF'` here-document
    for l in body.lines() {
        if let Some(end) = &heredoc {
            let last = cmds.last_mut().expect("heredoc belongs to a command");
            last.0.push('\n');
            last.0.push_str(l);
            if l.trim() == end {
                heredoc = None;
            }
        } else if let Some(c) = l.trim_start().strip_prefix("$ ") {
            heredoc = c.split_once("<<").map(|(_, r)| r.trim().trim_matches(['\'', '"', '-']).split_whitespace().next().unwrap_or("EOF").trim_matches(['\'', '"']).to_string());
            cmds.push((c.to_string(), vec![]));
        } else if let Some(last) = cmds.last_mut() {
            if !l.trim().is_empty() {
                last.1.push(l.trim_end().to_string());
            }
        }
    }
    for (cmd, expected) in cmds {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .current_dir(dir.path())
            .env("PATH", &path)
            .env("WJ_NO_STALE_WARN", "1")
            // Git Bash (MSYS) rewrites arguments that look like Unix paths (`fs.read=/etc/hosts` became `C:/Program Files/Git/etc/hosts`)
            // before wj sees them; a fence means the text it shows. No effect on other shells.
            .env("MSYS_NO_PATHCONV", "1")
            .env("MSYS2_ARG_CONV_EXCL", "*")
            .output()
            .map_err(|e| e.to_string())?;
        let text = normalize_scratch(
            &format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            dir.path(),
        );
        if !out.status.success() {
            return Err(format!("`{cmd}` exited {:?}: {}", out.status.code(), text.trim()));
        }
        let mut from = 0;
        for e in expected {
            match text[from..].find(e.trim()) {
                Some(i) => from += i + e.trim().len(),
                None => return Err(format!("`{cmd}`: expected line {e:?} not found in output {:?}", text.trim())),
            }
        }
    }
    Ok(())
}

/// What a `sh,verify` fence's own temp dir reads as in its expected output, on every OS: `<fence>/notes.txt` matches
/// `/tmp/.tmpAb12/notes.txt` on Linux, `/private/var/…/notes.txt` on macOS and `C:\Users\me\AppData\Local\Temp\.tmpAb12\notes.txt`
/// on Windows. A fence that has to name a file outside its project (a capability denial, say) can then say it in full.
pub const SCRATCH_TOKEN: &str = "<fence>";

/// `text` with every spelling of the scratch directory `root` (as given and canonical, with and without Windows' verbatim
/// `\\?\` prefix, each with `\` or `/` separators) replaced by `SCRATCH_TOKEN`, and the backslashes in the rest of such a path
/// (up to whitespace, a quote, a backtick, `)`, `]` or `,`) turned into `/`. Text outside those paths, backslashes included,
/// is left as it is; so is a longer name that only starts with the root's name.
pub fn normalize_scratch(text: &str, root: &Path) -> String {
    let mut forms: Vec<String> = Vec::new();
    let mut add = |p: &Path| {
        let s = p.to_string_lossy().to_string();
        let plain = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        for f in [
            s.clone(),
            s.replace('\\', "/"),
            plain.clone(),
            plain.replace('\\', "/"),
        ] {
            if !f.is_empty() && !forms.contains(&f) {
                forms.push(f);
            }
        }
    };
    add(root);
    if let Ok(c) = std::fs::canonicalize(root) {
        add(&c);
    }
    let ends_path = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ')' | ']' | ',');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((i, len)) = forms
        .iter()
        .filter_map(|f| rest.find(f.as_str()).map(|i| (i, f.len())))
        .min_by_key(|&(i, len)| (i, std::cmp::Reverse(len)))
    {
        out.push_str(&rest[..i]);
        let tail = &rest[i + len..];
        if !tail
            .chars()
            .next()
            .is_none_or(|c| c == '/' || c == '\\' || c == ':' || ends_path(c))
        {
            // `…/.tmpAb12x`: another name that starts with the root's; keep it
            out.push_str(&rest[i..i + len]);
            rest = tail;
            continue;
        }
        let end = tail.find(ends_path).unwrap_or(tail.len());
        out.push_str(SCRATCH_TOKEN);
        out.push_str(&tail[..end].replace('\\', "/"));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod scratch_tests {
    use super::*;

    #[test]
    fn a_path_under_the_scratch_root_reads_as_the_token_on_every_os() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let native = format!(
            "capability denied: fs.read({})",
            root.join("notes.txt").display()
        );
        assert_eq!(
            normalize_scratch(&native, root),
            "capability denied: fs.read(<fence>/notes.txt)"
        );
        let windows_style = format!("at {}\\sub\\sum.wj:16:16 then", root.display());
        assert_eq!(
            normalize_scratch(&windows_style, root),
            "at <fence>/sub/sum.wj:16:16 then"
        );
        let canonical = std::fs::canonicalize(root).unwrap();
        let c = format!("x {}/a.txt", canonical.display());
        assert_eq!(normalize_scratch(&c, root), "x <fence>/a.txt");
        assert_eq!(
            normalize_scratch(&root.display().to_string(), root),
            "<fence>"
        );
    }

    #[test]
    fn text_outside_the_scratch_root_is_left_alone_backslashes_included() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for s in [
            r"C:\etc\hosts and a\b",
            "/etc/hosts",
            r"printf 'a\nb'",
            "plain text",
        ] {
            assert_eq!(normalize_scratch(s, root), s);
        }
        let sibling = format!("{}x\\y", root.display());
        assert_eq!(
            normalize_scratch(&sibling, root),
            sibling,
            "a longer name is not the root"
        );
        let mixed = format!(r"{}\n.txt then C:\other\path", root.display());
        assert_eq!(
            normalize_scratch(&mixed, root),
            r"<fence>/n.txt then C:\other\path"
        );
    }
}
