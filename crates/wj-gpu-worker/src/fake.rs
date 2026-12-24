//! A CPU-backed device with the kernel IR's reference semantics (`kir::eval_lane`), so every route, cap and fallback
//! is testable without a GPU (inside the Mac sandbox too). Its faults are set by the harness that builds it, never by a
//! job.

use crate::kir::{self, EvalMode, Kernel};
use crate::device::{Admitted, Device, DeviceError, Output};
use std::time::{Duration, Instant};

/// A fault the fake device injects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Flip the low mantissa bit of lane `l`'s stored values (a wrong answer the client must catch).
    CorruptLane(u32),
    /// Every launch fails with device-lost.
    LoseDevice,
    /// Sleep this long before computing (deadline tests).
    Delay(u64),
    /// Flag every `k`-th lane (a device that cannot do those lanes bit-exactly).
    FlagEvery(u32),
    /// Flush subnormal results to zero (a device without the precise contract).
    Ftz,
    /// Answer correctly for this many launches, then flip every stored lane (a device that goes wrong after the
    /// client stopped comparing in full).
    CorruptAfter(u64),
    /// Every launch is refused: the device cannot run the kernel (a shader its driver did not compile, say).
    Refuse,
}

/// The fake device.
#[derive(Clone, Debug)]
pub struct FakeDevice {
    pub admitted: Admitted,
    pub fault: Fault,
    /// Launches run so far.
    pub launches: u64,
}

impl FakeDevice {
    pub fn new(admitted: Admitted, fault: Fault) -> FakeDevice {
        FakeDevice { admitted, fault, launches: 0 }
    }
}

impl Device for FakeDevice {
    fn key(&self) -> String {
        format!("fake-cpu-{:?}", self.fault).to_lowercase()
    }

    fn admitted(&self) -> Admitted {
        self.admitted
    }

    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        self.launches += 1;
        match self.fault {
            Fault::LoseDevice => return Err(DeviceError::Lost),
            Fault::Refuse => return Err(DeviceError::Unsupported),
            Fault::Delay(ms) => std::thread::sleep(Duration::from_millis(ms)),
            _ => {}
        }
        let mode = EvalMode { ftz: self.fault == Fault::Ftz };
        let mut out = kir::outputs(k);
        let mut scratch = kir::scratch();
        let mut flags = Vec::new();
        for lane in 0..k.n {
            if lane % 4096 == 0 && Instant::now() > deadline {
                return Err(DeviceError::Timeout);
            }
            kir::eval_lane(k, lane, &mut out, mode, &mut scratch);
            if let Fault::FlagEvery(e) = self.fault {
                if e > 0 && lane % e == 0 {
                    flags.push(lane);
                }
            }
        }
        if Instant::now() > deadline {
            return Err(DeviceError::Timeout);
        }
        let lo = k.lo as usize;
        let outs = k
            .bufs
            .iter()
            .zip(out)
            .filter(|(b, _)| b.written)
            .map(|(_, mut v)| {
                if let Fault::CorruptLane(l) = self.fault {
                    if let Some(x) = v.get_mut(lo + l as usize).filter(|_| l < k.n) {
                        *x = flip(*x, k.width);
                    }
                }
                if matches!(self.fault, Fault::CorruptAfter(c) if self.launches > c) {
                    for x in &mut v[lo..lo + k.n as usize] {
                        *x = flip(*x, k.width);
                    }
                }
                v[lo..lo + k.n as usize].to_vec()
            })
            .collect();
        Ok(Output { outs, flags })
    }
}

fn flip(x: f64, w: kir::Width) -> f64 {
    match w {
        kir::Width::F32 => f32::from_bits((x as f32).to_bits() ^ 1) as f64,
        kir::Width::F64 => f64::from_bits(x.to_bits() ^ 1),
    }
}
