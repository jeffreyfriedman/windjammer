//! A CPU-backed device with the kernel IR's reference semantics (`kir::eval_lane`), so every route, cap and fallback
//! is testable without a GPU (inside the Mac sandbox too). Its faults are set by the harness that builds it, never by a
//! job.

use crate::kir::{self, Data, EvalMode, Kernel, Width};
use crate::worker::{Admitted, Device, DeviceError, Output};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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
    /// At the first launch only: flag every `k`-th lane and store a wrong value there, in the result and in a resident
    /// buffer alike.
    FlagWrong(u32),
    /// Flush subnormal results to zero (a device without the precise contract).
    Ftz,
    /// Answer correctly for this many launches, then flip every stored lane (a device that goes wrong after the
    /// client stopped comparing in full).
    CorruptAfter(u64),
    /// Answer correctly for this many launches, lose the device at the next one, then work again with nothing held.
    LoseAfter(u64),
    /// Forget every resident buffer once, right after this many launches (at least 1), as a restarted worker would.
    Restart(u64),
    /// Every read-back of a resident buffer fails (no staging memory); the buffers stay.
    ReadFails,
}

/// The fake device.
#[derive(Clone, Debug)]
pub struct FakeDevice {
    pub admitted: Admitted,
    pub fault: Fault,
    /// Launches run so far.
    pub launches: u64,
    /// Elements held in resident slots right now (shared, so a test sees it while the worker owns the device).
    pub held_elems: Arc<AtomicU64>,
    /// The budget it reports, and the largest buffer it keeps.
    pub budget: Option<u64>,
    pub max_buffer: u64,
    slots: HashMap<u64, Data>,
    epoch: u64,
}

impl FakeDevice {
    pub fn new(admitted: Admitted, fault: Fault) -> FakeDevice {
        FakeDevice {
            admitted,
            fault,
            launches: 0,
            held_elems: Arc::default(),
            budget: Some(1 << 30),
            max_buffer: u64::MAX,
            slots: HashMap::new(),
            epoch: 0,
        }
    }

    fn count(&self) {
        self.held_elems.store(self.slots.values().map(|d| d.len() as u64).sum(), Ordering::SeqCst);
    }
}

impl Device for FakeDevice {
    fn key(&self) -> String {
        format!("fake-cpu-{:?}", self.fault).to_lowercase()
    }

    fn admitted(&self) -> Admitted {
        self.admitted
    }

    fn store(&mut self, slot: u64, _width: Width, data: Data) -> Result<(), DeviceError> {
        if self.fault == Fault::LoseDevice {
            return Err(DeviceError::Lost);
        }
        self.slots.insert(slot, data);
        self.count();
        Ok(())
    }

    fn free(&mut self, slot: u64) {
        self.slots.remove(&slot);
        self.count();
    }

    fn load(&mut self, slot: u64, lo: u64, n: u64) -> Result<Data, DeviceError> {
        if self.fault == Fault::ReadFails {
            return Err(DeviceError::OutOfMemory);
        }
        let (lo, hi) = (lo as usize, (lo + n) as usize);
        match self.slots.get(&slot) {
            Some(Data::Float(v)) => v.get(lo..hi).map(|v| Data::Float(v.to_vec())),
            Some(Data::Int(v)) => v.get(lo..hi).map(|v| Data::Int(v.to_vec())),
            _ => None,
        }
        .ok_or(DeviceError::Lost)
    }

    fn reset(&mut self) {
        self.slots.clear();
        self.count();
        self.epoch += 1;
    }

    fn epoch(&self) -> u64 {
        self.epoch
    }

    fn budget(&self) -> Option<u64> {
        self.budget
    }

    fn max_buffer_size(&self) -> u64 {
        self.max_buffer
    }

    fn run(&mut self, k: &Kernel, deadline: Instant) -> Result<Output, DeviceError> {
        self.launches += 1;
        match self.fault {
            Fault::LoseDevice => return Err(DeviceError::Lost),
            Fault::LoseAfter(c) if self.launches == c + 1 => return Err(DeviceError::Lost),
            Fault::Delay(ms) => std::thread::sleep(Duration::from_millis(ms)),
            _ => {}
        }
        // bind the resident slots
        let resident: Vec<(usize, u64)> = k.bufs.iter().enumerate().filter_map(|(i, b)| match b.data {
            Data::Resident { name, .. } => Some((i, name)),
            _ => None,
        }).collect();
        let mut bound = Cow::Borrowed(k);
        for &(i, slot) in &resident {
            bound.to_mut().bufs[i].data = self.slots.get(&slot).ok_or(DeviceError::Lost)?.clone();
        }
        let k = &*bound;
        let mode = EvalMode { ftz: self.fault == Fault::Ftz };
        let mut out = kir::outputs(k);
        let mut scratch = kir::scratch();
        let mut flags = Vec::new();
        for lane in 0..k.n {
            if lane % 4096 == 0 && Instant::now() > deadline {
                return Err(DeviceError::Timeout);
            }
            kir::eval_lane(k, lane, &mut out, mode, &mut scratch);
            let every = match self.fault {
                Fault::FlagEvery(e) => e,
                Fault::FlagWrong(e) if self.launches == 1 => e,
                _ => 0,
            };
            if every > 0 && lane % every == 0 {
                flags.push(lane);
            }
        }
        if Instant::now() > deadline {
            return Err(DeviceError::Timeout);
        }
        let lo = k.lo as usize;
        let outs: Vec<Vec<f64>> = k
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
                if matches!(self.fault, Fault::FlagWrong(_)) {
                    for &l in &flags {
                        v[lo + l as usize] = flip(v[lo + l as usize], k.width);
                    }
                }
                v[lo..lo + k.n as usize].to_vec()
            })
            .collect();
        // a written resident buffer keeps what the kernel stored
        for ((i, _), lanes) in k.bufs.iter().enumerate().filter(|(_, b)| b.written).zip(&outs) {
            if let Some(&(_, slot)) = resident.iter().find(|(r, _)| *r == i) {
                if let Some(Data::Float(v)) = self.slots.get_mut(&slot) {
                    v[lo..lo + lanes.len()].copy_from_slice(lanes);
                }
            }
        }
        if self.fault == Fault::Restart(self.launches) {
            self.reset();
        }
        Ok(Output { outs, flags })
    }
}

fn flip(x: f64, w: kir::Width) -> f64 {
    match w {
        kir::Width::F32 => f32::from_bits((x as f32).to_bits() ^ 1) as f64,
        kir::Width::F64 => f64::from_bits(x.to_bits() ^ 1),
    }
}
