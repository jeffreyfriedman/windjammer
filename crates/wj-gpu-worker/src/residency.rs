//! The resident buffers: which client holds which buffer on the device, and the caps on that. A name is looked up only
//! under the client that sent the job (the client part of its job file's name), so one client's names mean nothing to
//! another. The device sees slot numbers from one counter, never reused.

use crate::caps::Caps;
use crate::kir::{BufKind, Width};
use crate::proto::{Code, Upload};
use crate::worker::{Device, DeviceError};
use std::collections::HashMap;

/// One held buffer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Held {
    pub slot: u64,
    pub width: Width,
    pub kind: BufKind,
    pub len: u64,
}

/// The bytes a buffer is counted as against the caps.
fn bytes(width: Width, kind: BufKind, len: u64) -> u64 {
    let each = if kind == BufKind::Float && width == Width::F32 { 4 } else { 8 };
    len.saturating_mul(each)
}

/// Every client's held buffers, at one device epoch.
pub(crate) struct Residency {
    clients: HashMap<String, HashMap<u64, Held>>,
    next_slot: u64,
    epoch: u64,
}

impl Residency {
    pub fn new(epoch: u64) -> Residency {
        Residency { clients: HashMap::new(), next_slot: 0, epoch }
    }

    /// Forget every name when the device dropped its slots.
    pub fn sync(&mut self, epoch: u64) {
        if epoch != self.epoch {
            self.clients.clear();
            self.epoch = epoch;
        }
    }

    /// The buffer `client` holds under `name`.
    pub fn find(&self, client: &str, name: u64) -> Option<Held> {
        self.clients.get(client)?.get(&name).copied()
    }

    /// Would `client` still be under every cap after keeping `uploads` (floats at `width`), none of them larger than
    /// the device's `max_buffer`?
    pub fn fits(&self, client: &str, width: Width, uploads: &[Upload], caps: &Caps, max_buffer: u64) -> Result<(), Code> {
        let mut new: HashMap<u64, u64> = HashMap::new();
        for u in uploads {
            let size = bytes(width, u.data.kind(), u.data.len() as u64);
            if size > max_buffer {
                return Err(Code::Cap);
            }
            if new.insert(u.name, size).is_some() {
                return Err(Code::Malformed); // one name twice in a job
            }
        }
        let size = |h: &Held| bytes(h.width, h.kind, h.len);
        let mine = self.clients.get(client);
        // what the client keeps beside the new buffers (a name uploaded again is replaced)
        let kept = || mine.into_iter().flatten().filter(|(n, _)| !new.contains_key(n));
        let added: u64 = new.values().sum();
        let count = kept().count() + new.len();
        let own = kept().map(|(_, h)| size(h)).sum::<u64>() + added;
        let replaced: u64 = mine.into_iter().flatten().filter(|(n, _)| new.contains_key(n)).map(|(_, h)| size(h)).sum();
        let total = self.clients.values().flat_map(HashMap::values).map(size).sum::<u64>() - replaced + added;
        if count > caps.max_resident_bufs {
            return Err(Code::Cap);
        }
        if own > caps.max_resident_bytes {
            return Err(Code::Cap);
        }
        if total > caps.max_resident_total_bytes {
            return Err(Code::Cap);
        }
        Ok(())
    }

    /// Keep one upload (the caller has checked `fits`). A replaced buffer is freed first, so a failed store leaves the
    /// name unheld, never holding the old contents.
    pub fn store(&mut self, client: &str, width: Width, u: Upload, dev: &mut dyn Device) -> Result<(), DeviceError> {
        self.release(client, u.name, dev);
        self.next_slot += 1;
        let held = Held { slot: self.next_slot, width, kind: u.data.kind(), len: u.data.len() as u64 };
        dev.store(held.slot, width, u.data)?;
        self.clients.entry(client.to_string()).or_default().insert(u.name, held);
        Ok(())
    }

    /// Free the buffer `client` holds under `name`; `false` when it holds none.
    pub fn release(&mut self, client: &str, name: u64, dev: &mut dyn Device) -> bool {
        let Some(mine) = self.clients.get_mut(client) else { return false };
        let Some(h) = mine.remove(&name) else { return false };
        dev.free(h.slot);
        if mine.is_empty() {
            self.clients.remove(client);
        }
        true
    }

    /// Free everything `client` holds.
    pub fn reset_client(&mut self, client: &str, dev: &mut dyn Device) {
        if let Some(mine) = self.clients.remove(client) {
            mine.values().for_each(|h| dev.free(h.slot));
        }
    }

    /// Free everything held by the clients `live` rejects.
    pub fn retain_clients(&mut self, live: impl Fn(&str) -> bool, dev: &mut dyn Device) {
        self.clients.retain(|client, mine| {
            let keep = live(client);
            if !keep {
                mine.values().for_each(|h| dev.free(h.slot));
            }
            keep
        });
    }
}
