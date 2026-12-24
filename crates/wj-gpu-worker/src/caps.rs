//! The worker's limits (design §3.3 T5). Every one fails closed: a job over a limit gets a `cap` error result; the
//! worker never truncates, never retries and never raises a limit for a job.

/// The limits a worker serves under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// A job file's size, in bytes.
    pub max_job_bytes: u64,
    /// Ops in a kernel.
    pub max_ops: usize,
    /// Buffers in a kernel.
    pub max_bufs: usize,
    /// Uniforms in a kernel.
    pub max_unis: usize,
    /// Lanes in a launch (`n`).
    pub max_lanes: u64,
    /// Elements in one buffer.
    pub max_elems: u64,
    /// Jobs of one client in one drain of the queue.
    pub max_inflight_per_client: usize,
    /// Jobs taken in one drain of the queue.
    pub max_queue: usize,
    /// Wall time of one job, in milliseconds (the smaller of this and the client's deadline).
    pub max_job_ms: u64,
    /// Consecutive device errors after which the worker stops.
    pub max_device_errors: u32,
    /// Bytes of resident buffers one client may hold.
    pub max_resident_bytes: u64,
    /// Resident buffers one client may hold.
    pub max_resident_bufs: usize,
    /// Bytes of resident buffers all clients together may hold.
    pub max_resident_total_bytes: u64,
}

impl Default for Caps {
    fn default() -> Caps {
        Caps {
            max_job_bytes: 256 << 20,
            max_ops: 4096,
            max_bufs: 16,
            max_unis: 64,
            max_lanes: 64 << 20,
            max_elems: 64 << 20,
            max_inflight_per_client: 4,
            max_queue: 64,
            max_job_ms: 10_000,
            max_device_errors: 3,
            max_resident_bytes: 256 << 20,
            max_resident_bufs: 256,
            max_resident_total_bytes: 1 << 30,
        }
    }
}
