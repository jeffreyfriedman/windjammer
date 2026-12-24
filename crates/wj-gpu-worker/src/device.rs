//! What the worker asks of a compute device (design §4), apart from the spool transport: so a real device and its
//! contract probe build and test on every OS, native Windows included, while `serve` stays unix-only.

use crate::kir::{Kernel, Width};
use std::time::Instant;

/// What a device reports after its contract probes (design §4): the widths it computes bit-exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub f32: bool,
    pub f64: bool,
}

impl Admitted {
    pub fn admits(self, w: Width) -> bool {
        match w {
            Width::F32 => self.f32,
            Width::F64 => self.f64,
        }
    }
}

/// A device failure: a job error, never retried (T6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceError {
    Lost,
    Timeout,
    OutOfMemory,
    /// The device cannot run this kernel (its shader does not compile there, say): a job error, not a device fault.
    Unsupported,
}

/// A device's answer for a launch: the written buffers' lanes `lo..lo+n` and the flagged lanes (offsets from `lo`).
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub outs: Vec<Vec<f64>>,
    pub flags: Vec<u32>,
}

/// A compute device. The worker hands it validated kernels only.
pub trait Device {
    /// A stable key for the adapter and driver (calibration and bars are per key).
    fn key(&self) -> String;
    /// The widths that passed the contract probe.
    fn admitted(&self) -> Admitted;
    /// Run a validated kernel before `deadline`.
    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError>;
}
