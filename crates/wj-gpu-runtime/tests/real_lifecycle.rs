//! The device lifecycle of the real backend, read through the debug-only `Device::lifecycle_counters`. Each driver-safety
//! fix in `src/wgpu_backend.rs` has a test here that fails when the fix is removed, on any adapter (CI: lavapipe), not
//! only on the NVIDIA driver whose races motivated them:
//! - one process-wide instance (Colab job 42: concurrent `vkCreateInstance` crashed in the loader);
//! - devices created and destroyed only under the lifecycle lock (Colab job 43: concurrent `vkDestroyDevice` deadlocked);
//! - every device destroyed (`ManuallyDrop` makes a leak possible by omission).
//!
//! Needs an adapter. On a GPU-less machine build with `--features software-adapter-for-tests` (debug only) so lavapipe
//! is used, and set `WJ_REQUIRE_GPU=1` so a missing adapter fails instead of skipping. Mutants: `scripts/verify-wj-gpu-mutations.sh --real`.
#![cfg(all(feature = "wgpu-backend", debug_assertions))]

mod common;
use common::*;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Barrier, Mutex, MutexGuard};
use std::time::Duration;
use wj_gpu::Device;

/// The counters are process-wide, so the tests in this file take turns: no test's opens land in another's deltas.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

/// Run `work(i, barrier)` on `n` threads sharing one barrier and collect the results in thread order. A panic on any
/// thread fails the test with that thread's message; a thread that has not finished after 120 s fails it as a hang
/// (a deadlock in the driver), so neither stalls the suite or hides behind the other.
fn at_once<T: Send + 'static>(n: usize, work: fn(usize, &Barrier) -> T) -> Vec<T> {
    let barrier = Arc::new(Barrier::new(n));
    let (tx, rx) = mpsc::channel();
    for i in 0..n {
        let (barrier, tx) = (barrier.clone(), tx.clone());
        std::thread::spawn(move || {
            let out = catch_unwind(AssertUnwindSafe(|| work(i, &barrier))).map_err(|p| {
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default()
            });
            let _ = tx.send((i, out));
        });
    }
    drop(tx);
    let mut got: Vec<Option<T>> = (0..n).map(|_| None).collect();
    for _ in 0..n {
        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok((i, Ok(v))) => got[i] = Some(v),
            Ok((i, Err(msg))) => panic!("thread {} panicked: {}", i, msg),
            Err(_) => panic!(
                "{} threads did not finish within 120 s: a hang in device open or drop",
                got.iter().filter(|g| g.is_none()).count()
            ),
        }
    }
    got.into_iter()
        .map(|g| g.expect("every thread reported"))
        .collect()
}

/// A device that has been used: one buffer written and read back, so it holds a resource when dropped.
fn used(i: usize) -> Option<Device> {
    real_device().map(|mut d| {
        let b = d.create_buffer("storage", 16).unwrap();
        d.write_buffer(b, 0, &[i as u8; 16]).unwrap();
        assert_eq!(
            d.read_buffer(b, 0, 16).unwrap(),
            vec![i as u8; 16],
            "thread {}",
            i
        );
        d
    })
}

#[test]
fn every_open_shares_one_instance() {
    let _turn = serial();
    let opened = at_once(8, |i, barrier| {
        barrier.wait();
        used(i).is_some()
    });
    assert!(
        opened.iter().all(|o| *o == opened[0]),
        "devices opened on some threads only: {:?}",
        opened
    );
    if !opened[0] {
        return; // no adapter: real_device printed SKIP (or failed under WJ_REQUIRE_GPU=1)
    }
    let c = Device::lifecycle_counters();
    assert_eq!(
        c.instances_created, 1,
        "8 concurrent opens created {} instances; the instance must be process-wide",
        c.instances_created
    );
}

/// Listing adapters enters the driver as `open` does, so it needs the shared instance and the lock too. This one runs on
/// a machine without an adapter as well: the instance is created and enumerated either way.
#[test]
fn listing_adapters_uses_the_shared_instance_under_the_lock() {
    let _turn = serial();
    at_once(8, |_, barrier| {
        barrier.wait();
        Device::list_adapters().len()
    });
    let c = Device::lifecycle_counters();
    assert_eq!(
        c.instances_created, 1,
        "listing adapters created an instance of its own"
    );
    assert_eq!(
        c.outside_lock, 0,
        "adapters were listed without the lifecycle lock ({} times)",
        c.outside_lock
    );
}

#[test]
fn devices_are_created_and_destroyed_under_the_lifecycle_lock() {
    let _turn = serial();
    let before = Device::lifecycle_counters();
    let Some(d) = used(0) else { return };
    drop(d);
    let after = Device::lifecycle_counters();
    assert_eq!(
        after.outside_lock, 0,
        "a device was opened or destroyed without the lifecycle lock ({} times)",
        after.outside_lock
    );
    assert_eq!(
        after.devices_created - before.devices_created,
        1,
        "one open must create one device"
    );
    assert_eq!(
        after.devices_destroyed - before.devices_destroyed,
        1,
        "dropping the Device must destroy its device"
    );
}

#[test]
fn eight_devices_dropped_at_once_are_all_destroyed() {
    let _turn = serial();
    let before = Device::lifecycle_counters();
    let had = at_once(8, |i, barrier| {
        let d = used(i);
        let had = d.is_some();
        barrier.wait();
        drop(d);
        had
    });
    assert!(
        had.iter().all(|o| *o == had[0]),
        "devices opened on some threads only: {:?}",
        had
    );
    if !had[0] {
        return;
    }
    let after = Device::lifecycle_counters();
    assert_eq!(
        after.devices_created - before.devices_created,
        8,
        "8 opens must create 8 devices"
    );
    assert_eq!(
        after.devices_destroyed - before.devices_destroyed,
        8,
        "8 dropped Devices must destroy 8 devices (a leak otherwise)"
    );
    assert_eq!(
        after.outside_lock, 0,
        "a device was opened or destroyed without the lifecycle lock ({} times)",
        after.outside_lock
    );
}
