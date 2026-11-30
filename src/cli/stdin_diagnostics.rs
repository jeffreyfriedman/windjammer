//! Several `--stdin-text` inputs run the same program on the same source, so each run would print the same
//! diagnostics again (in the short and in the long layout). A multi-input run prints them once, before
//! `=== input 1 ===`, in one layout: the one-line agent form (`WJ_ERROR_FORMAT=agent` / `--error-format agent`),
//! otherwise the human block. Everything else a run writes stays with its input.

/// What a run's standard error holds: its diagnostics (one layout) and everything else.
pub struct Split {
    pub diagnostics: String,
    pub rest: String,
}

/// Is the agent diagnostics layout selected on this command line or by `WJ_ERROR_FORMAT`?
pub fn agent_layout(args: &[String]) -> bool {
    let flag = args
        .windows(2)
        .find(|w| w[0] == "--error-format")
        .map(|w| w[1].clone())
        .or_else(|| args.iter().find_map(|a| a.strip_prefix("--error-format=").map(str::to_string)));
    flag.or_else(|| crate::toolchain::env::get("WJ_ERROR_FORMAT")).is_some_and(|f| f == "agent")
}

fn after_level(line: &str) -> Option<&str> {
    line.strip_prefix("warning[").or_else(|| line.strip_prefix("error["))
}

/// `warning[W0016] message: file 13:13, 14:14 (help: ..)`: the one-line layout of the interpreter's lint report.
fn is_short(line: &str) -> bool {
    after_level(line).and_then(|r| r.split_once(']')).is_some_and(|(code, after)| !code.is_empty() && after.starts_with(' '))
}

/// `warning[W0002]: message` followed by its location and source lines: the check's snippet layout.
fn is_snippet_head(line: &str) -> bool {
    after_level(line).is_some_and(|r| r.contains("]: "))
}

/// `warning: message [W0016]` followed by `  --> file:line:col` and `  = note:` / `  = help:` lines: the block layout.
fn is_block_head(line: &str) -> bool {
    (line.starts_with("warning: ") || line.starts_with("error: ")) && line.ends_with(']') && line.contains(" [W")
}

/// `file:line:col: warning W0002: message | help: ..`: the agent layout.
fn is_agent_line(line: &str) -> bool {
    let mut parts = line.splitn(4, ':');
    let (Some(_), Some(l), Some(c), Some(tail)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let t = tail.trim_start();
    digits(l) && digits(c) && (t.starts_with("warning W") || t.starts_with("error W"))
}

fn is_run_note(line: &str) -> bool {
    line.starts_with("note: these lints do not stop `wj run`")
}

/// Separate a run's standard error into diagnostics (one layout: agent lines, else blocks, else snippets, else
/// short lines; in agent mode blocks become agent lines) and the rest, in order.
pub fn split(stderr: &str, agent: bool, relative_to: Option<&str>) -> Split {
    let (mut agent_lines, mut blocks, mut snippets, mut shorts) = (String::new(), String::new(), String::new(), String::new());
    let (mut rest, mut notes) = (String::new(), String::new());
    // which collector the lines of the current multi-line block go to (a block ends at a blank line)
    let mut open: Option<bool> = None; // Some(true): block layout, Some(false): snippet layout
    for line in stderr.lines() {
        if let Some(is_block) = open {
            let target = if is_block { &mut blocks } else { &mut snippets };
            if line.trim().is_empty() {
                open = None;
            }
            target.push_str(line);
            target.push('\n');
            continue;
        }
        let (target, opens) = if is_block_head(line) {
            (&mut blocks, Some(true))
        } else if is_snippet_head(line) {
            (&mut snippets, Some(false))
        } else if is_short(line) {
            (&mut shorts, None)
        } else if is_agent_line(line) {
            (&mut agent_lines, None)
        } else if is_run_note(line) {
            (&mut notes, None)
        } else {
            (&mut rest, None)
        };
        target.push_str(line);
        target.push('\n');
        open = opens;
    }
    let diagnostics = if agent {
        if !agent_lines.is_empty() {
            agent_lines + &notes
        } else if !blocks.is_empty() {
            crate::diagnostics::render::agent_lint_text(&blocks, relative_to) + &notes
        } else {
            shorts
        }
    } else if !blocks.is_empty() {
        crate::diagnostics::render::collapse_repeated_lint_blocks(&blocks, relative_to) + &notes
    } else if !snippets.is_empty() {
        snippets + &notes
    } else if !agent_lines.is_empty() {
        agent_lines + &notes
    } else {
        shorts
    };
    Split { diagnostics, rest }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: &str = "warning[W0016] trait method `Rule::kind` has no body: main.wj 13:13 (help: write `&self`)\n";
    const BLOCK: &str = "warning: trait method `Rule::kind` has no body [W0016]\n  --> main.wj:13:13\n  = note: n\n  = help: write `&self`\n\n";

    #[test]
    fn one_layout_is_kept_and_the_program_text_stays_in_the_rest() {
        let s = split(&format!("{SHORT}boom\n{BLOCK}"), false, None);
        assert_eq!(s.diagnostics, BLOCK);
        assert_eq!(s.rest, "boom\n");
    }

    #[test]
    fn agent_layout_is_one_line_per_diagnostic() {
        let s = split(&format!("{SHORT}{BLOCK}"), true, None);
        assert_eq!(s.diagnostics, "main.wj:13:13: warning W0016: trait method `Rule::kind` has no body | help: write `&self`\n");
    }

    #[test]
    fn short_lines_alone_are_kept() {
        assert_eq!(split(SHORT, false, None).diagnostics, SHORT);
    }
}
