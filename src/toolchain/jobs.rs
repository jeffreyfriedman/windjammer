//! Job caps for nested and parallel `wj` runs: `wj test --jobs N` / `WJ_TEST_JOBS`, the child marker
//! `WJ_PARENT_JOBS`, the size of the compiler's rayon pool, and the `CARGO_BUILD_JOBS` every spawned cargo inherits.
//! See MODULE.md.

use super::env;

/// `WJ_TEST_JOBS`: how many tests `wj test` runs at once (the `--jobs` flag wins).
pub const TEST_JOBS_ENV: &str = "WJ_TEST_JOBS";
/// Set on every process a capped `wj` spawns: the number of siblings sharing the machine.
pub const PARENT_JOBS_ENV: &str = "WJ_PARENT_JOBS";

/// A job count: a whole number of at least 1.
pub fn parse_jobs(s: &str) -> Result<usize, String> {
    match s.trim().parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("`{s}` is not a job count (a whole number, 1 or more)")),
    }
}

/// The effective test job cap: the flag, else `WJ_TEST_JOBS` (a bad value is ignored), else none (all cores).
pub fn resolve_test_jobs(flag: Option<usize>, env_value: Option<&str>) -> Option<usize> {
    flag.or_else(|| env_value.and_then(|v| parse_jobs(v).ok()))
}

/// The rayon pool size this process should use, or `None` to leave rayon's default (all cores).
/// An explicit `RAYON_NUM_THREADS` always wins; then a test job cap (this process runs `n` jobs, so it
/// gets a share of the cores); then a parent marker (this is a child of a capped `wj`).
pub fn pool_threads(rayon_env: Option<&str>, test_jobs: Option<usize>, parent_jobs: Option<usize>, cores: usize) -> Option<usize> {
    if rayon_env.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    test_jobs.or(parent_jobs).map(|n| (cores / n.max(1)).max(1))
}

/// The `CARGO_BUILD_JOBS` every cargo child of this process should inherit, or `None` to leave it alone.
/// An explicit valid `CARGO_BUILD_JOBS` always wins; then a test job cap or a parent marker gives the same share of
/// the cores as the rayon pool (`cores / n`, at least 1). With no cap, cargo keeps its default (all cores).
pub fn cargo_jobs(env_cargo_jobs: Option<&str>, test_jobs: Option<usize>, parent_jobs: Option<usize>, cores: usize) -> Option<usize> {
    if env_cargo_jobs.is_some_and(|v| parse_jobs(v).is_ok()) {
        return None;
    }
    test_jobs.or(parent_jobs).filter(|n| *n >= 1).map(|n| (cores / n).max(1))
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Called once at startup, before any rayon use. `flag` is `wj test --jobs`. Exports the child marker
/// (so every process this `wj` spawns shares the cap), exports `CARGO_BUILD_JOBS` (so every cargo child inherits
/// its share, including the spawn sites that bypass `configure_cargo_command`) and builds the global rayon pool when a cap applies.
/// Returns the pool size when it was set here.
pub fn init(flag: Option<usize>) -> Option<usize> {
    let jobs = resolve_test_jobs(flag, env::get(TEST_JOBS_ENV).as_deref());
    let parent = env::get(PARENT_JOBS_ENV).and_then(|v| parse_jobs(&v).ok());
    if let Some(n) = jobs {
        std::env::set_var(PARENT_JOBS_ENV, n.to_string());
    }
    if let Some(n) = cargo_jobs(env::get("CARGO_BUILD_JOBS").as_deref(), jobs, parent, cores()) {
        std::env::set_var("CARGO_BUILD_JOBS", n.to_string());
    }
    let n = pool_threads(env::get("RAYON_NUM_THREADS").as_deref(), jobs, parent, cores())?;
    rayon::ThreadPoolBuilder::new().num_threads(n).build_global().ok()?;
    Some(n)
}

/// The size of the pool this process actually runs with.
pub fn effective_threads() -> usize {
    rayon::current_num_threads()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_zero_and_junk() {
        assert_eq!(parse_jobs("3"), Ok(3));
        assert!(parse_jobs("0").is_err());
        assert!(parse_jobs("x").is_err());
    }

    #[test]
    fn flag_beats_env() {
        assert_eq!(resolve_test_jobs(Some(2), Some("5")), Some(2));
        assert_eq!(resolve_test_jobs(None, Some("5")), Some(5));
        assert_eq!(resolve_test_jobs(None, Some("zero")), None);
        assert_eq!(resolve_test_jobs(None, None), None);
    }

    #[test]
    fn pool_share_rules() {
        assert_eq!(pool_threads(None, None, None, 8), None);
        assert_eq!(pool_threads(None, Some(2), None, 8), Some(4));
        assert_eq!(pool_threads(None, Some(1), None, 8), Some(8));
        assert_eq!(pool_threads(None, None, Some(4), 8), Some(2));
        assert_eq!(pool_threads(None, None, Some(16), 8), Some(1));
        assert_eq!(pool_threads(Some("3"), Some(2), Some(4), 8), None);
    }

    #[test]
    fn cargo_jobs_share_rules() {
        assert_eq!(cargo_jobs(None, Some(2), None, 8), Some(4));
        assert_eq!(cargo_jobs(None, None, Some(16), 8), Some(1));
        assert_eq!(cargo_jobs(Some("3"), Some(2), None, 8), None);
        assert_eq!(cargo_jobs(None, Some(2), None, 1), Some(1));
        assert_eq!(cargo_jobs(None, None, None, 8), None);
        // a junk or empty value is not an explicit cap
        assert_eq!(cargo_jobs(Some("zero"), Some(2), None, 8), Some(4));
        assert_eq!(cargo_jobs(Some(""), None, Some(4), 8), Some(2));
    }
}
