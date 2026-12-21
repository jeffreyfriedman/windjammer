//! Ratchets are inequalities (docs/design/generated-files-out-of-git.md, step 3).
//!
//! * The base guard: with `WJ_RATCHET_BASE=<merge-base sha>` (scripts/lib/ratchet-base.sh) no ceiling row may rise
//!   above its value at the merge-base without a new `# ratchet-raise <value>: <reason>` marker above it. This also
//!   proves a `scripts/ratchet-tighten.sh` PR only lowers values (`ratchet_diff_only_lowers`).
//! * The format gate: ceiling rows are separated by a blank line, so two PRs editing neighboring rows merge cleanly.
//! * Must-fail fixtures: a raised ceiling, reused slack, a grown function and a conflicting merge each go red.

#[path = "common/arch_scan.rs"]
mod arch_scan;
#[path = "common/ratchet.rs"]
mod ratchet;
#[path = "common/scratch.rs"]
mod scratch;

use ratchet::{ceiling_raises, parse_rows, raise_allowed, slack_reuse, Counts, Format};
use std::path::Path;
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

// ---------------------------------------------------------------------------------------------
// The real gates
// ---------------------------------------------------------------------------------------------

/// `ratchet_diff_only_lowers`: against the merge-base no ceiling row rises (a new non-zero row counts as a rise)
/// unless this PR adds an explicit raise marker above it.
#[test]
fn ratchet_diff_only_lowers() {
    let Some(base) = ratchet::base_commit(root()) else {
        return ratchet::note_no_base("ceiling files");
    };
    let v = ratchet::guard_files(root(), &base);
    assert!(
        v.is_empty(),
        "a ceiling was raised above the merge-base {}. Fix the code instead, or raise the row on purpose with \
         `# ratchet-raise <value>: <reason>` directly above it:\n{}",
        &base[..base.len().min(12)],
        v.join("\n")
    );
}

/// Rows are separated by a blank line: two consecutive row lines would conflict when neighbors are edited.
fn adjacent_rows(text: &str, format: Format) -> Vec<String> {
    let is_row = |l: &str| match format {
        Format::Toml => l.starts_with('"'),
        Format::Tsv | Format::Set => !l.is_empty() && !l.starts_with('#'),
    };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines
        .windows(2)
        .filter(|w| is_row(w[0]) && is_row(w[1]))
        .map(|w| format!("  `{}` is directly followed by `{}`", w[0], w[1]))
        .collect()
}

#[test]
fn ceiling_files_separate_rows_with_a_blank_line() {
    let mut bad = Vec::new();
    for (rel, format) in ratchet::CEILING_FILES {
        let text = std::fs::read_to_string(root().join(rel)).unwrap_or_default();
        bad.extend(adjacent_rows(&text, *format).into_iter().map(|l| format!("{rel}:{l}")));
    }
    assert!(bad.is_empty(), "ceiling rows need a blank line between them (neighboring edits then merge cleanly):\n{}", bad.join("\n"));
}

#[test]
fn every_ceiling_file_exists_and_has_rows_or_is_empty_on_purpose() {
    for (rel, _) in ratchet::CEILING_FILES {
        assert!(root().join(rel).exists(), "{rel} is listed in tests/common/ratchet.rs CEILING_FILES but missing");
    }
}

// ---------------------------------------------------------------------------------------------
// Must-fail fixtures
// ---------------------------------------------------------------------------------------------

const BASE: &str = "[long_functions]\n\n\"src/a.rs::f\" = 310\n\n\"src/b.rs::g\" = 305\n";

#[test]
fn must_fail_raising_a_ceiling_without_the_allow_marker() {
    let raised = BASE.replace("= 310", "= 311");
    let v = ceiling_raises("t", BASE, &raised, Format::Toml);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(v[0].contains("src/a.rs::f"), "{v:?}");
    // a brand-new non-zero row is a raise too
    let added = format!("{BASE}\n\"src/c.rs::h\" = 301\n");
    assert_eq!(ceiling_raises("t", BASE, &added, Format::Toml).len(), 1);
    // lowering, zeroing and removing rows are fine
    let lowered = BASE.replace("= 310", "= 305").replace("\n\"src/b.rs::g\" = 305\n", "\n\"src/b.rs::g\" = 0\n");
    assert!(ceiling_raises("t", BASE, &lowered, Format::Toml).is_empty());
    assert!(ceiling_raises("t", BASE, "[long_functions]\n", Format::Toml).is_empty());
}

#[test]
fn the_allow_marker_must_be_new_and_cover_the_value() {
    let marked = BASE.replace("\"src/a.rs::f\" = 310", "# ratchet-raise 320: split lands next week\n\"src/a.rs::f\" = 315");
    assert!(ceiling_raises("t", BASE, &marked, Format::Toml).is_empty(), "a new marker covering the value allows the raise");
    let too_high = marked.replace("= 315", "= 321");
    assert_eq!(ceiling_raises("t", BASE, &too_high, Format::Toml).len(), 1, "a marker only covers up to its value");
    // the marker already exists at the base: it cannot be reused for a second raise
    let again = marked.replace("= 315", "= 318");
    assert_eq!(ceiling_raises("t", &marked, &again, Format::Toml).len(), 1, "an old marker is spent");
    assert_eq!(raise_allowed(BASE, &marked, Format::Toml, None).get("src/a.rs::f"), Some(&320));
    assert!(raise_allowed(&marked, &marked, Format::Toml, None).is_empty());
}

#[test]
fn must_fail_reusing_slack_against_the_merge_base() {
    // ceiling 10, measured at the base 8 (an earlier improvement left 2 of slack), HEAD measures 9.
    let counts = |n: u64| Counts::from([("src/a.rs".to_string(), n)]);
    let ceiling = counts(10);
    let (base, head) = (counts(8), counts(9));
    assert!(arch_scan::compare(&head, &ceiling).regressions.is_empty(), "the ceiling alone lets it through");
    let v = slack_reuse("t", &head, &base, &Default::default());
    assert_eq!(v.len(), 1, "against the base it is red: {v:?}");
    // equal to the base, or lower, is fine; an explicit marker for the key allows a rise
    assert!(slack_reuse("t", &counts(8), &base, &Default::default()).is_empty());
    assert!(slack_reuse("t", &counts(7), &base, &Default::default()).is_empty());
    let allowed = std::collections::BTreeMap::from([("src/a.rs".to_string(), 9)]);
    assert!(slack_reuse("t", &head, &base, &allowed).is_empty());
    // a new file (absent at the base) with a non-zero count is a rise
    assert_eq!(slack_reuse("t", &counts(1), &Counts::new(), &Default::default()).len(), 1);
}

#[test]
fn must_fail_a_function_grown_past_its_ceiling_but_shrinking_is_only_a_note() {
    let m = |n: u64| Counts::from([("src/a.rs::f".to_string(), n)]);
    let ceiling = m(310);
    assert_eq!(arch_scan::compare(&m(311), &ceiling).regressions.len(), 1, "growth is red");
    let shrunk = arch_scan::compare(&m(300), &ceiling);
    assert!(shrunk.regressions.is_empty(), "shrinking is green");
    assert_eq!(shrunk.stale.len(), 1, "and is reported as can tighten");
    // the real scanner sees one more line in a long function
    let body = |n: usize| format!("fn big() {{\n{}}}\n", "    let x = 1;\n".repeat(n));
    let len = |n: usize| arch_scan::functions(&arch_scan::strip_code(&body(n)))[0].len;
    assert_eq!(len(301) + 1, len(302));
}

#[test]
fn the_format_gate_notices_adjacent_rows() {
    assert!(!adjacent_rows("[s]\n\"a\" = 1\n\"b\" = 2\n", Format::Toml).is_empty());
    assert!(adjacent_rows("[s]\n\n\"a\" = 1\n\n\"b\" = 2\n", Format::Toml).is_empty());
    assert!(!adjacent_rows("a\t1\nb\t2\n", Format::Tsv).is_empty());
    assert!(adjacent_rows("# c\na\t1\n\nb\t2\n", Format::Tsv).is_empty());
}

#[test]
fn rows_parse_in_every_ceiling_format() {
    let toml = "[caps]\n\n\"a=b.rs\" = 3\n\n[dead]\n\n\"x.rs\" = \"reason = text\"\n\n[[allow]]\nfile = \"t.rs\"\n# ratchet-raise 5: why\nmax = 4\n";
    let rows = parse_rows(toml, Format::Toml);
    assert_eq!(rows[&("caps".to_string(), "a=b.rs".to_string())].value, 3);
    assert_eq!(rows[&("dead".to_string(), "x.rs".to_string())].value, 1);
    let t = &rows[&("allow".to_string(), "t.rs".to_string())];
    assert_eq!((t.value, t.raise), (4, Some(5)));
    assert_eq!(parse_rows("# h\np/q.rs\t2\n\nr.rs\t1\n", Format::Tsv).len(), 2);
    assert_eq!(parse_rows("# h\nentry one\n\nentry two\n", Format::Set).len(), 2);
}

// ---------------------------------------------------------------------------------------------
// Merge fixture: neighboring rows edited on two branches merge without a conflict
// ---------------------------------------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// Lower row `lo` on one branch and row `hi` on another; true when the merge is clean.
fn merges_cleanly(initial: &str, edit_a: (&str, &str), edit_b: (&str, &str)) -> bool {
    let dir = scratch::Scratch::new("ratchet-merge");
    let file = dir.path().join("ceilings.toml");
    assert!(git(dir.path(), &["init", "-q", "-b", "main"]).0);
    std::fs::write(&file, initial).unwrap();
    assert!(git(dir.path(), &["add", "-A"]).0);
    assert!(git(dir.path(), &["commit", "-qm", "base"]).0);
    for (branch, (from, to)) in [("a", edit_a), ("b", edit_b)] {
        assert!(git(dir.path(), &["checkout", "-q", "-b", branch, "main"]).0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(from), "{from} not in file");
        std::fs::write(&file, text.replace(from, to)).unwrap();
        assert!(git(dir.path(), &["commit", "-qam", branch]).0);
    }
    assert!(git(dir.path(), &["checkout", "-q", "a"]).0);
    git(dir.path(), &["merge", "--no-edit", "b"]).0
}

#[test]
fn adjacent_row_edits_from_two_branches_merge_without_conflict() {
    let spaced = "[s]\n\n\"a\" = 10\n\n\"b\" = 20\n\n\"c\" = 30\n\n\"d\" = 40\n";
    assert!(
        merges_cleanly(spaced, ("\"b\" = 20", "\"b\" = 19"), ("\"c\" = 30", "\"c\" = 29")),
        "neighboring rows separated by blank lines must merge cleanly"
    );
    // controls: the same edits on a file without blank lines conflict, and two edits of one row conflict
    let packed = "[s]\n\"a\" = 10\n\"b\" = 20\n\"c\" = 30\n\"d\" = 40\n";
    assert!(
        !merges_cleanly(packed, ("\"b\" = 20", "\"b\" = 19"), ("\"c\" = 30", "\"c\" = 29")),
        "control: without blank lines git conflicts (this is why the format exists)"
    );
    assert!(!merges_cleanly(spaced, ("\"b\" = 20", "\"b\" = 19"), ("\"b\" = 20", "\"b\" = 18")), "the same row still conflicts");
}

#[test]
fn assert_ratchet_names_the_ratchet_and_prints_offenders_but_only_notes_slack() {
    ratchet::assert_ratchet("zero ceiling", 0, 0, || unreachable!("no offenders to print"));
    ratchet::assert_ratchet("slack", 1, 3, || unreachable!());
    let err = std::panic::catch_unwind(|| ratchet::assert_ratchet("G2 round-trip divergences", 1, 0, || "offender-xyz".to_string())).unwrap_err();
    let msg = err.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(msg.contains("G2 round-trip divergences") && msg.contains("offender-xyz"), "{msg}");
}

// ---------------------------------------------------------------------------------------------
// The base guard needs no environment variable (WJ_RATCHET_BASE unset)
// ---------------------------------------------------------------------------------------------

const GUARDED: &str = "docs/bare-name-lookup-baseline.toml";

/// A scratch repo whose trunk ref `origin/next/v0.50.0` points at a commit with row `"a.rs" = 1`, then one more
/// commit that writes `head_text` over the ceiling file. Returns the trunk commit.
fn repo_with_trunk(dir: &scratch::Scratch, head_text: &str) -> String {
    let file = dir.path().join(GUARDED);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    assert!(git(dir.path(), &["init", "-q", "-b", "main"]).0);
    std::fs::write(&file, "[caps]\n\n\"a.rs\" = 1\n").unwrap();
    assert!(git(dir.path(), &["add", "-A"]).0);
    assert!(git(dir.path(), &["commit", "-qm", "base"]).0);
    let base = git(dir.path(), &["rev-parse", "HEAD"]).1.trim().to_string();
    assert!(git(dir.path(), &["update-ref", "refs/remotes/origin/next/v0.50.0", &base]).0);
    std::fs::write(&file, head_text).unwrap();
    assert!(git(dir.path(), &["commit", "-qam", "head"]).0);
    base
}

/// Must-fail: with the variable unset the base is computed from the trunk ref and an unmarked raise is rejected.
#[test]
fn unmarked_raise_is_rejected_with_the_base_variable_unset() {
    let dir = scratch::Scratch::new("ratchet-unset-base");
    let base = repo_with_trunk(&dir, "[caps]\n\n\"a.rs\" = 2\n");
    let resolved = ratchet::resolve_base(dir.path(), None).expect("base resolves from the trunk ref");
    assert_eq!(resolved.as_deref(), Some(base.as_str()));
    let v = ratchet::guard_files(dir.path(), &base);
    assert!(v.iter().any(|l| l.contains("a.rs") && l.contains("ceiling 2 > base 1")), "raise not caught: {v:?}");
}

/// Control: the same raise with a marker is accepted, so the test above fails for the right reason.
#[test]
fn marked_raise_is_accepted_with_the_base_variable_unset() {
    let dir = scratch::Scratch::new("ratchet-unset-base-ok");
    let base = repo_with_trunk(&dir, "[caps]\n\n# ratchet-raise 2: needed\n\"a.rs\" = 2\n");
    let resolved = ratchet::resolve_base(dir.path(), None).unwrap();
    assert_eq!(resolved.as_deref(), Some(base.as_str()));
    assert!(ratchet::guard_files(dir.path(), &base).is_empty());
}

/// Fail closed: a git checkout with no trunk ref, or a variable naming a missing commit, is an error, not a skip.
/// Without git the guard is skipped (`Ok(None)`).
#[test]
fn base_guard_fails_closed_in_git_and_skips_without_git() {
    let git_dir = scratch::Scratch::new("ratchet-no-trunk");
    assert!(git(git_dir.path(), &["init", "-q", "-b", "main"]).0);
    std::fs::write(git_dir.path().join("f"), "x").unwrap();
    assert!(git(git_dir.path(), &["add", "-A"]).0);
    assert!(git(git_dir.path(), &["commit", "-qm", "c"]).0);
    assert!(ratchet::resolve_base(git_dir.path(), None).is_err(), "no trunk ref must fail closed");
    assert!(ratchet::resolve_base(git_dir.path(), Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")).is_err());
    let plain = scratch::Scratch::new("ratchet-no-git");
    assert_eq!(ratchet::resolve_base(plain.path(), None), Ok(None));
}

#[test]
fn a_pending_raise_marker_does_not_cross_a_section_header() {
    let text = "[a]\n\n# ratchet-raise 5: why\n\n[b]\n\n\"k.rs\" = 5\n";
    let rows = parse_rows(text, Format::Toml);
    let row = rows.get(&("b".to_string(), "k.rs".to_string())).expect("row parsed");
    assert!(row.marker.is_none() && row.raise.is_none(), "marker leaked across the header: {row:?}");
}
