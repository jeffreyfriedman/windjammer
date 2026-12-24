//! Resource limits of a sandboxed run (`--limits fuel=N,wall=SECS,output=BYTES,calls=N,mem=MB`, ADR-0021 section 12).
//!
//! * `fuel`   evaluated expressions in the tree walker (a limit forces the walker: the compiled engine does not tick)
//! * `wall`   seconds of real time, polled every 1024 steps
//! * `output` bytes written to standard output and error
//! * `calls`  gated effect calls (console output is not counted)
//! * `mem`    resident memory of the process in MiB, polled every 8192 steps (a coarse bound meant for a one-shot sandbox process).
//!   Under `wj test`, the growth of the process's peak resident memory during the test: it can undercount after a larger
//!   earlier test (the test may reuse that headroom without moving the peak), and it never over-reports.
//!
//! Exceeding one stops the run with exit status 124 and a message naming the limit. The error is not catchable by the program.

use super::engine::Interpreter;
use super::error::{Ctl, ErrorKind, RuntimeError};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LimitSpec {
    pub fuel: Option<u64>,
    pub wall: Option<Duration>,
    pub output: Option<usize>,
    pub calls: Option<usize>,
    pub mem_mb: Option<u64>,
}

impl LimitSpec {
    /// `fuel=1e8,wall=10,output=65536,calls=20,mem=256`
    pub fn parse(text: &str) -> Result<LimitSpec, String> {
        let mut s = LimitSpec::default();
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (k, v) = part.split_once('=').ok_or_else(|| format!("--limits takes name=value pairs, found `{part}`"))?;
            let num = |v: &str| -> Result<f64, String> { v.trim().parse::<f64>().map_err(|_| format!("--limits {k}: `{v}` is not a number")) };
            match k.trim() {
                "fuel" => s.fuel = Some(num(v)? as u64),
                "wall" => s.wall = Some(Duration::from_secs_f64(num(v)?.max(0.0))),
                "output" => s.output = Some(num(v)? as usize),
                "calls" => s.calls = Some(num(v)? as usize),
                "mem" => s.mem_mb = Some(num(v)? as u64),
                other => return Err(format!("--limits: unknown limit `{other}` (known: fuel, wall, output, calls, mem)")),
            }
        }
        Ok(s)
    }
}

pub struct Limits {
    spec: LimitSpec,
    /// Read only when a wall limit is set: a host without a clock (wasm32-unknown-unknown) runs fuel-only limits.
    started: Option<Instant>,
    /// Evaluated expressions so far: what `--limits fuel` budgets.
    pub fuel_used: u64,
    pub out_bytes: usize,
    pub calls_made: usize,
    exceeded: Option<String>,
    /// Peak resident MiB when the count of `mem` started: the process peak never goes down, so a test is charged only
    /// for the growth above it (0 = the whole peak, as `wj run`).
    rss_base_mb: u64,
}

/// Linear memory of the WebAssembly instance in MiB (the browser playground, ADR-0034).
#[cfg(target_arch = "wasm32")]
fn rss_mb() -> u64 {
    (core::arch::wasm32::memory_size(0) as u64 * 65536) / (1024 * 1024)
}

/// Peak resident set size of this process in MiB (0 when unknown).
#[cfg(not(target_arch = "wasm32"))]
fn rss_mb() -> u64 {
    crate::platform::peak_rss_bytes() / (1024 * 1024)
}

/// The message of the error a `--timeout` stop ends the test with.
pub(crate) const STOPPED: &str = "stopped by --timeout";

fn limit_error(msg: String) -> Ctl {
    Ctl::Err(Box::new(RuntimeError::new(ErrorKind::Limit, msg)))
}

/// The limit a `ErrorKind::Limit` error stopped the run on (`fuel`, `wall`, `mem`, `calls`, `output`), `None` for the
/// `--timeout` stop.
pub fn limit_name(e: &RuntimeError) -> Option<&'static str> {
    if e.kind != ErrorKind::Limit || e.message == STOPPED {
        return None;
    }
    let m = e.message.strip_prefix("limit exceeded: ")?;
    [("fuel", "fuel"), ("wall time", "wall"), ("memory", "mem"), ("effect calls", "calls"), ("output", "output")]
        .into_iter()
        .find(|(prefix, _)| m.starts_with(prefix))
        .map(|(_, name)| name)
}

impl Interpreter {
    /// Count `mem` from the process's peak resident size now (a test run after others starts from their peak).
    pub fn limit_mem_from_here(&mut self) {
        if let Some(l) = self.limits.as_mut() {
            l.rss_base_mb = rss_mb();
        }
    }

    pub fn set_limits(&mut self, spec: LimitSpec) {
        let started = spec.wall.map(|_| Instant::now());
        self.limits = Some(Box::new(Limits { spec, started, fuel_used: 0, out_bytes: 0, calls_made: 0, exceeded: None, rss_base_mb: 0 }));
    }

    /// Stop the run, cooperatively, once `flag` is set. The one stop contract of both engines: the tree walker polls
    /// it every 1024 steps (`limit_tick`), the resolved engine at every loop iteration and call (`poll_stop`), and
    /// machine code at every loop head (`jit/lower.rs`, `jit/mod.rs`).
    pub fn set_stop_flag(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        if self.limits.is_none() {
            self.set_limits(LimitSpec::default()); // the walker ticks only with limits
        }
        self.stop = flag;
    }

    /// The error a stopped run ends with (not catchable by the program).
    pub(crate) fn stop_ctl() -> Ctl {
        limit_error(STOPPED.to_string())
    }

    /// Has the stop been requested? One relaxed load.
    #[inline(always)]
    pub(crate) fn stop_requested(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The poll of the resolved engine: at loop back-edges and calls.
    #[inline(always)]
    pub(crate) fn poll_stop(&self) -> Result<(), Ctl> {
        if self.stop_requested() {
            return Err(Self::stop_ctl());
        }
        Ok(())
    }

    /// Fuel used, effect calls and output bytes so far (for `--result-json`).
    pub fn usage(&self) -> (u64, usize, usize) {
        self.limits.as_ref().map_or((0, 0, 0), |l| (l.fuel_used, l.calls_made, l.out_bytes))
    }

    /// Peak resident memory of the process in MiB so far, for `--result-json`; `None` when the host cannot say. It is
    /// the whole process's peak (the interpreter and the parsed program count), the figure `--limits mem` measures
    /// growth of.
    pub fn peak_mem_mb(&self) -> Option<u64> {
        Some(rss_mb()).filter(|mb| *mb > 0)
    }

    /// One evaluated expression.
    #[inline]
    pub(crate) fn limit_tick(&mut self) -> Result<(), Ctl> {
        let Some(l) = self.limits.as_mut() else { return Ok(()) };
        l.fuel_used += 1;
        if let Some(m) = &l.exceeded {
            return Err(limit_error(m.clone()));
        }
        if let Some(f) = l.spec.fuel {
            if l.fuel_used > f {
                return Err(limit_error(format!("limit exceeded: fuel ({f} steps); raise it with --limits fuel=N")));
            }
        }
        if l.fuel_used % 1024 == 0 {
            if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(limit_error(STOPPED.to_string()));
            }
            if let (Some(w), Some(started)) = (l.spec.wall, l.started) {
                if started.elapsed() > w {
                    return Err(limit_error(format!("limit exceeded: wall time ({:.1}s); raise it with --limits wall=SECONDS", w.as_secs_f64())));
                }
            }
        }
        if l.fuel_used % 8192 == 0 {
            if let Some(m) = l.spec.mem_mb {
                if rss_mb().saturating_sub(l.rss_base_mb) > m {
                    return Err(limit_error(format!("limit exceeded: memory ({m} MiB); raise it with --limits mem=MIB")));
                }
            }
        }
        Ok(())
    }

    /// One gated effect call.
    pub(crate) fn limit_call(&mut self) -> Result<(), Ctl> {
        let Some(l) = self.limits.as_mut() else { return Ok(()) };
        l.calls_made += 1;
        match l.spec.calls {
            Some(c) if l.calls_made > c => Err(limit_error(format!("limit exceeded: effect calls ({c}); raise it with --limits calls=N"))),
            _ => Ok(()),
        }
    }

    /// Bytes the program wrote; the run stops at the next step once the limit is passed.
    pub(crate) fn limit_output(&mut self, n: usize) {
        if let Some(l) = self.limits.as_mut() {
            l.out_bytes += n;
            if let Some(o) = l.spec.output {
                if l.out_bytes > o && l.exceeded.is_none() {
                    l.exceeded = Some(format!("limit exceeded: output ({o} bytes); raise it with --limits output=BYTES"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_parse() {
        let s = LimitSpec::parse("fuel=1e6, wall=2.5,output=100,calls=3,mem=64").unwrap();
        assert_eq!((s.fuel, s.output, s.calls, s.mem_mb), (Some(1_000_000), Some(100), Some(3), Some(64)));
        assert_eq!(s.wall, Some(Duration::from_millis(2500)));
        assert!(LimitSpec::parse("fuel").is_err());
        assert!(LimitSpec::parse("speed=1").is_err());
        assert!(LimitSpec::parse("fuel=lots").is_err());
    }

    /// `mem=N` limits need a real reading on every native host: 0 would silently disable them.
    #[test]
    #[cfg(any(unix, windows))]
    fn rss_is_measured_on_native_hosts() {
        let _ballast = vec![1u8; 8 * 1024 * 1024];
        assert!(rss_mb() > 0, "rss_mb() returned 0 on a native host");
    }
}
