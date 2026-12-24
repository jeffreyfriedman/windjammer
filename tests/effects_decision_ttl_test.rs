#![cfg(unix)]

//! ADR-0021: the names that are only checked (exists, metadata, ...) are decided from a cache, and a cached decision is served for
//! at most its time-to-live.
//!
//! This file compiles the capability model itself (`caps_core` below) instead of using the library's, for two reasons:
//!
//! * the clock the test moves exists only under `cfg(test)`, and a library that a test links is not a test build. So no library
//!   build has the clock, with any feature (`the_library_has_no_manual_clock`).
//! * every granted write in a process drops every cached decision (`Grant::check`), so a writer test beside this one could empty
//!   the cache between a check and the one that must be served from it. The copy has its own process-wide state, which only the
//!   tests in this file and the copy's own unit tests touch; none of those makes a check that is a write or starts a program.
//!
//!     cargo test --release --test effects_decision_ttl

// the casts clippy finds in `fdio` are needed on macOS, where `st_mode` and `S_IFMT` are narrower than u32
#[path = "../crates/windjammer-runtime/src/caps_core/mod.rs"]
#[allow(dead_code, clippy::unnecessary_cast)]
mod caps_core;
#[path = "common/scratch.rs"]
mod scratch;

use caps_core::grant::{decision_ttl, Grant};
use caps_core::kind::EffectKind;
use scratch::Scratch;
use std::path::Path;
use std::time::Duration;

/// Re-point `l` at `target` (create a temporary link, rename it over `l`: atomic, as `ln -sfn`).
fn point_link(dir: &Path, target: &str) {
    let tmp = dir.join("l.tmp");
    std::os::unix::fs::symlink(dir.join(target), &tmp).unwrap();
    std::fs::rename(&tmp, dir.join("l")).unwrap();
}

/// After the link went to the denied directory, an `Ok` may be served for at most the time-to-live: the entry that served it was
/// made before the swap, and an entry older than the time-to-live is not served.
///
/// The time-to-live is read from a clock the test moves (`Grant::use_manual_clock`), so the test decides how old the cached
/// decision is at every check instead of hoping the scheduler puts a check inside a 100 microsecond window: each round caches an
/// allowed decision, swaps the link to the denied directory, and checks at ages from zero up to twice the time-to-live. The
/// checks younger than the time-to-live must be served from the cache; the ones at or past it must be decided again.
#[test]
fn cached_checks_are_stale_for_at_most_the_ttl() {
    let dir = Scratch::new("decision-ttl");
    for d in ["granted", "denied"] {
        std::fs::create_dir(dir.join(d)).unwrap();
        std::fs::write(dir.join(d).join("f.txt"), d).unwrap();
    }
    let mut g = Grant::sandbox(&dir);
    g.allow(EffectKind::FsRead, "./granted/**");
    let path = dir.join("l/f.txt").to_string_lossy().to_string();
    let ttl = decision_ttl();
    let clock = g.use_manual_clock();
    let nano = Duration::from_nanos(1);
    for round in 0..50 {
        point_link(&dir, "granted");
        // whatever an earlier round cached is older than the time-to-live now; this check decides from the granted directory and
        // caches the decision
        clock.advance(ttl * 2);
        assert!(
            g.check(&EffectKind::FsRead, Some(&path)).is_ok(),
            "the granted directory must be allowed"
        );
        point_link(&dir, "denied");
        let mut age = Duration::ZERO;
        for at in [Duration::ZERO, ttl / 2, ttl - nano, ttl, ttl * 2] {
            clock.advance(at - age);
            age = at;
            let served = g.check(&EffectKind::FsRead, Some(&path)).is_ok();
            assert_eq!(
                served,
                age < ttl,
                "round {round}: a decision {age:?} old, time-to-live {ttl:?}"
            );
        }
    }
}

/// Stands in for `Grant::use_manual_clock` where the library has none. A method of the type itself wins over this one, so a
/// library build with the clock does not compile this file: the result would not be a `bool`.
trait NoManualClock {
    fn use_manual_clock(&self) -> bool {
        true
    }
}

impl NoManualClock for windjammer::ir::effect_facts::Grant {}

/// A program that could reach the clock could stop it, and so switch off the time limit of its own capability checks.
#[test]
fn the_library_has_no_manual_clock() {
    let none: bool =
        windjammer::ir::effect_facts::Grant::sandbox(Path::new("/")).use_manual_clock();
    assert!(none);
}
