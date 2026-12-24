//! Residency for the GPU worker route (design `interp-offload-residency-readback.md` §2): which of a launch's vectors
//! the worker's device already holds, the jobs that keep the worker's buffers and this table in step, and the device
//! epoch. The table itself is `wj_lane_kernel::resident`.
//!
//! A vector's mirror is keyed by its body's identity and is current while its write generation is unchanged. Nothing is
//! retried: after a lost device, a timeout or a worker that forgot a buffer, the epoch moves, every mirror is forgotten
//! and the next job is preceded by a namespace reset.

use super::gpu_launch::job;
use crate::interpreter::vecbody::{take_dropped_bodies, Packed, VecBody};
use std::rc::Rc;
use wj_gpu_worker::client::{Client, Failure, Status};
use wj_gpu_worker::kir::{self, BufKind, Data, Width};
use wj_gpu_worker::proto::{Reply, Request, Upload};
use wj_lane_kernel::resident::{resident_budget, ElemKind, Lookup, Resident, Shape};

/// A connection to the worker and what its device holds for this client.
pub(crate) struct Link {
    pub(super) client: Client,
    pub(super) mirrors: Mirrors,
}

/// Why a launch got no reply.
#[derive(Debug)]
pub(super) enum Gave {
    /// The worker no longer holds what this table says it does.
    Forgot,
    /// The client gave the job up. The connection stays; the namespace is reset before the next job.
    Timeout,
    /// An f32 vector holds a value that is not an f32.
    Inexact,
    /// The route cannot be used any more.
    Off(Failure),
}

/// What the device holds. No table: the device reports no budget, and every launch sends its vectors inline.
pub(crate) struct Mirrors {
    /// Keyed by `VecBody::body_id`; the token is the write generation.
    table: Option<Resident<u64, u64>>,
    epoch: u64,
    /// The epoch moved: the worker may hold buffers this table has forgotten.
    reset_due: bool,
    hits: usize,
    released: usize,
}

impl Mirrors {
    pub(super) fn new(status: &Status) -> Mirrors {
        let budget = resident_budget(status.budget, None).map(|b| b.min(status.resident_bytes));
        let table = budget.map(|b| {
            let mut t = Resident::new(b, 0);
            t.set_limits(
                status.max_buffer,
                usize::try_from(status.resident_bufs).unwrap_or(usize::MAX),
            );
            t
        });
        Mirrors {
            table,
            epoch: 0,
            reset_due: false,
            hits: 0,
            released: 0,
        }
    }

    /// The device's contents are unknown: a new epoch.
    fn lose(&mut self) {
        self.epoch += 1;
        self.reset_due = true;
        if let Some(t) = &mut self.table {
            t.sync_epoch(self.epoch);
        }
    }

    /// Queue the release of every mirror whose vector has been dropped.
    fn collect(&mut self) {
        for id in take_dropped_bodies() {
            if let Some(t) = &mut self.table {
                t.release(&id);
            }
        }
    }

    /// Send the queued releases as one job.
    fn release(&mut self, client: &mut Client) -> Result<(), Gave> {
        let names = self
            .table
            .as_mut()
            .map(Resident::take_releases)
            .unwrap_or_default();
        self.released = names.len();
        if names.is_empty() {
            return Ok(());
        }
        let gave = match client.submit(&job(Request::Release { names })) {
            Ok(Reply::Done) => return Ok(()),
            Ok(_) => Gave::Forgot,
            Err(Failure::Timeout) => Gave::Timeout,
            Err(f) => return Err(Gave::Off(f)),
        };
        self.lose();
        Err(gave)
    }

    /// Give each of the kernel's buffers its data: the name of a current mirror, a name to upload to, or (no room, no
    /// table) the elements themselves. Returns the uploads.
    fn bind(
        &mut self,
        kernel: &mut kir::Kernel,
        bodies: &[Rc<VecBody>],
    ) -> Result<Vec<Upload>, Gave> {
        let width = kernel.width;
        let mut uploads = Vec::new();
        self.hits = 0;
        for (buf, body) in kernel.bufs.iter_mut().zip(bodies) {
            // `wire_kernel` states every buffer's kind and length and leaves its contents to this
            let Data::Resident { kind, len, .. } = buf.data else {
                continue;
            };
            let Some(t) = &mut self.table else {
                buf.data = elements(body, width)?;
                continue;
            };
            let (id, gen) = (body.body_id(), body.gen());
            let name = match t.lookup(&id, |g| *g == gen) {
                Lookup::Hit(name) => {
                    self.hits += 1;
                    Some(name)
                }
                Lookup::Stale | Lookup::Miss => {
                    let (elem, each) = match (kind, width) {
                        (BufKind::Float, Width::F32) => (ElemKind::F32, 4),
                        (BufKind::Float, Width::F64) => (ElemKind::F64, 8),
                        (BufKind::Int, _) => (ElemKind::I32, 8),
                    };
                    let shape = Shape {
                        kind: elem,
                        len,
                        bytes: len.saturating_mul(each),
                    };
                    match t.admit(self.epoch, id, shape, gen) {
                        Ok(name) => {
                            uploads.push(Upload {
                                name,
                                data: elements(body, width)?,
                            });
                            Some(name)
                        }
                        Err(_) => None,
                    }
                }
            };
            match name {
                Some(name) => {
                    t.pin(&id);
                    buf.data = Data::Resident { name, kind, len };
                }
                None => {
                    t.release(&id);
                    buf.data = elements(body, width)?;
                }
            }
        }
        Ok(uploads)
    }

    /// Run `kernel`, whose buffers hold `bodies` in order. In this order: the releases of dropped and evicted mirrors,
    /// then the uploads and the run. Every written vector's mirror is stale from here until `current`.
    pub(super) fn run(
        &mut self,
        client: &mut Client,
        mut kernel: kir::Kernel,
        bodies: &[Rc<VecBody>],
    ) -> Result<Reply, Gave> {
        self.collect();
        if self.reset_due {
            match client.submit(&job(Request::ResetNamespace)) {
                Ok(Reply::Done) => self.reset_due = false,
                Ok(_) => return Err(Gave::Off(Failure::Malformed)),
                Err(f) => return Err(Gave::Off(f)),
            }
        }
        let uploads = match self.bind(&mut kernel, bodies) {
            Ok(u) => u,
            Err(e) => {
                // mirrors were admitted whose uploads will not be sent
                self.lose();
                return Err(e);
            }
        };
        self.release(client)?;
        if let Some(t) = &mut self.table {
            for (_, body) in kernel.bufs.iter().zip(bodies).filter(|(b, _)| b.written) {
                t.mark_stale(&body.body_id());
            }
        }
        let reply = client.submit(&job(Request::Run { uploads, kernel }));
        if let Some(t) = &mut self.table {
            t.unpin_all();
        }
        match reply {
            Ok(r @ Reply::Ok { .. }) => Ok(r),
            Ok(r) => {
                self.lose();
                Ok(r)
            }
            Err(Failure::Timeout) => {
                self.lose();
                Err(Gave::Timeout)
            }
            Err(f) => Err(Gave::Off(f)),
        }
    }

    /// The device's copy of the vector `id` equals the host's at generation `gen` (the eager commit of a verified
    /// launch).
    pub(super) fn current(&mut self, id: u64, gen: u64) {
        if let Some(t) = &mut self.table {
            t.retoken(&id, gen);
        }
    }

    /// The `[gpu]` line's account of the last launch of `buffers` vectors; `None` without residency.
    pub(super) fn note(&self, buffers: usize) -> Option<String> {
        self.table.as_ref()?;
        Some(format!(
            "resident: {} of {buffers} vectors already on the device, {} released",
            self.hits, self.released
        ))
    }
}

/// The inline elements of a vector `wire_kernel` admitted.
fn elements(body: &VecBody, width: Width) -> Result<Data, Gave> {
    match body.packed() {
        Some(Packed::Float(x, _)) => {
            // `kir::validate` checks this for inline data only, and an upload is not inline data
            if width == Width::F32 && !x.iter().all(|x| x.is_nan() || f64::from(*x as f32) == *x) {
                return Err(Gave::Inexact);
            }
            Ok(Data::Float(x.clone()))
        }
        Some(Packed::Int(x, _)) => Ok(Data::Int(x.clone())),
        _ => unreachable!("`wire_kernel` admits packed float and int vectors only"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::value::FloatTy;
    use std::sync::atomic::Ordering;
    use wj_gpu_worker::caps::Caps;
    use wj_gpu_worker::client::connect;
    use wj_gpu_worker::fake::{FakeDevice, Fault};
    use wj_gpu_worker::worker::{Admitted, Handle};

    const LANES: usize = 64;
    const BYTES: u64 = 4 * LANES as u64;
    /// The vectors the table's budget holds.
    const HELD: u64 = 20;

    fn body(seed: u32) -> Rc<VecBody> {
        let v = (0..LANES as u32)
            .map(|i| f64::from((seed.wrapping_add(i) % 251) as f32))
            .collect();
        Rc::new(VecBody::from_packed(Packed::Float(v, FloatTy::F32)))
    }

    fn floats(b: &VecBody) -> &[f64] {
        match b.packed() {
            Some(Packed::Float(v, _)) => v,
            _ => panic!("a float body"),
        }
    }

    /// `y[i] = x[i] + y[i]`, contents left to `run`.
    fn add() -> kir::Kernel {
        let buf = |written| kir::Buf {
            data: Data::Resident {
                name: 0,
                kind: BufKind::Float,
                len: LANES as u64,
            },
            written,
        };
        let ops = vec![
            kir::Op::Load(0, 0),
            kir::Op::Load(1, 0),
            kir::Op::F(kir::FOp::Add, 0, Some(1)),
            kir::Op::Store(1, 2),
        ];
        kir::Kernel {
            width: Width::F32,
            lo: 0,
            n: LANES as u32,
            bufs: vec![buf(false), buf(true)],
            unis: Vec::new(),
            ops,
        }
    }

    /// 10,000 launches over 100 vectors with drops, copies and host writes. Every launch's lanes are the host's sum (so
    /// no mirror is stale), the device never holds more than the budget, and once every vector is dropped one drain
    /// leaves nothing held. Mutants `resnorelease` and `resnoevict` turn this red.
    #[test]
    fn resident_no_leak() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("spool");
        let mut dev = FakeDevice::new(
            Admitted {
                f32: true,
                f64: true,
            },
            Fault::None,
        );
        dev.budget = Some(4 * HELD * BYTES);
        let held = dev.held_elems.clone();
        let _worker = Handle::spawn(&root, Box::new(dev), Caps::default()).unwrap();
        let mut client = connect(&root).map_err(|a| a.text()).unwrap();
        let mut mirrors = Mirrors::new(&client.status);
        let mut bodies: Vec<Rc<VecBody>> = (0..100).map(body).collect();
        let mut x = 0x9e37_79b9u32;
        let mut draw = |n: usize| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize % n
        };
        let mut hits = 0;
        for launch in 0..10_000u32 {
            let k = draw(100);
            match draw(8) {
                0 => bodies[k] = body(launch),
                1 => {
                    let copy = (*bodies[draw(100)]).clone();
                    bodies[k] = Rc::new(copy);
                }
                2 => match Rc::make_mut(&mut bodies[k]).packed_mut() {
                    Some(Packed::Float(v, _)) => v[draw(LANES)] = f64::from((launch % 97) as f32),
                    _ => panic!("a float body"),
                },
                _ => {}
            }
            // mostly a few vectors, so that some stay resident
            let a = if draw(2) == 0 { draw(8) } else { draw(100) };
            let b = (a + 1 + draw(99)) % 100;
            if Rc::strong_count(&bodies[b]) != 1 {
                continue;
            }
            let pair = [bodies[a].clone(), bodies[b].clone()];
            let want: Vec<f64> = floats(&pair[0])
                .iter()
                .zip(floats(&pair[1]))
                .map(|(p, q)| f64::from(*p as f32 + *q as f32))
                .collect();
            let reply = mirrors.run(&mut client, add(), &pair).unwrap();
            drop(pair);
            let Reply::Ok { outs, .. } = reply else {
                panic!("launch {launch}: {reply:?}")
            };
            assert_eq!(outs[0], want, "launch {launch}: a stale mirror was bound");
            hits += mirrors.hits;
            let y = Rc::make_mut(&mut bodies[b]);
            match y.packed_mut() {
                Some(Packed::Float(v, _)) => v.copy_from_slice(&outs[0]),
                _ => panic!("a float body"),
            }
            mirrors.current(y.body_id(), y.gen());
            assert!(
                held.load(Ordering::SeqCst) * 4 <= HELD * BYTES,
                "launch {launch}: over the budget"
            );
        }
        assert!(hits > 1000, "residency was not exercised: {hits} hits");
        drop(bodies);
        mirrors.collect();
        mirrors.release(&mut client).unwrap();
        assert!(
            mirrors.table.as_ref().is_some_and(Resident::is_empty),
            "a dropped vector still has a mirror"
        );
        assert_eq!(
            held.load(Ordering::SeqCst),
            0,
            "the worker still holds buffers"
        );
    }
}
