//! Deterministic cooperative scheduler for threads and tasks.
//!
//! Every spawned thread gets its own OS thread (a private native stack, so the tree walker can
//! recurse), but only one runs at a time: a baton (`Mutex<usize>` + `Condvar`) names the running
//! task and the interpreter state that belongs to a task (scope, frames, depth...) is swapped on
//! every switch. Tasks run until they block (join, recv on an empty channel, a held lock, sleep...),
//! so a run is a pure function of the program and the schedule seed:
//!
//! * seed 0: FIFO order; `main` keeps running after `spawn`. A task is preempted only when it passes [`POLLS_PER_TURN`]
//!   synchronization points in a row without a switch, as a loop that polls a lock or an atomic does: then the next
//!   runnable task goes first, or, when the others all wait for time, [`POLL_TURN_NS`] of it passes. Without that such
//!   a loop would never end, because the task it waits for would never run.
//! * seed N != 0: at synchronization points (lock, atomic op, send, recv, spawn, join) a seeded
//!   xorshift decides whether to switch to another runnable task, exploring other interleavings.
//!
//! `sleep` and timeouts use a virtual clock: when every task is blocked the clock jumps to the
//! earliest deadline, so programs that sleep do not make the interpreter slow, and the order of
//! sleep-ordered events is exact. A live `wj run` (`real_sleep`) also waits for each jump in real time, so a
//! program waiting on the outside world sees it move; the virtual clock still orders the events. If nothing can run and nothing is waiting on the clock the program
//! has deadlocked, which is reported as an error (real Rust would hang).
//!
//! One-thread mode (`Sched::one_thread`, the default on wasm32, where there are no OS threads; ADR-0034): a task is
//! not a thread but a nested call. When the running task blocks, the scheduler picks the next task exactly as above
//! and, if that task has not started, runs it to completion on top of the blocked task's stack (its context swapped
//! in the same way), then re-checks. A task that has started is always a caller further down the same stack, so it
//! cannot be resumed until the tasks above it finish: when the schedule would resume one, the run stops with an
//! `Unsupported` error that says so, never with a different interleaving. Programs whose tasks run to completion or
//! wait only on tasks that start later (every `spawn`/`join`/`scope` sample in the book) print exactly what the
//! thread mode prints; `tests/interpreter_one_thread_tasks_test.rs` holds the two modes together on the
//! concurrency corpus.
//!
//! The interpreter is not `Send`; handing `*mut Interpreter` between the task threads is sound
//! because the baton guarantees exactly one thread touches it at a time (the mutex hand-off orders
//! the memory accesses).

use super::engine::{Interpreter, Scope};
use super::error::{ErrorKind, RuntimeError, R};
use super::value::*;
use crate::parser::Type;
use crate::source_map::Location;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

const TASK_STACK: usize = 256 << 20;
const TASK_STACK_HEADROOM: usize = 32 << 20;
/// How many synchronization points in a row a task passes before the others get a turn. High enough that a
/// program that merely locks a lot keeps the plain FIFO order.
const POLLS_PER_TURN: u32 = 10_000;
/// The virtual time those [`POLLS_PER_TURN`] synchronization points stand for when every other task waits for time:
/// about what they take to interpret.
const POLL_TURN_NS: u64 = 10_000_000;

pub(crate) struct Ctx {
    scope: Scope,
    frames: Vec<Scope>,
    depth: usize,
    backtrace: Vec<(Rc<str>, Option<&'static Location>)>,
    cur: Option<&'static Location>,
    stack_guard: Option<(usize, usize)>,
    type_hint: Option<Type>,
    expected: Option<(usize, Type)>,
    rstack: Vec<Value>,
}

impl Ctx {
    fn fresh() -> Ctx {
        Ctx {
            scope: Scope::new(0),
            frames: Vec::new(),
            depth: 0,
            backtrace: Vec::new(),
            cur: None,
            stack_guard: None,
            type_hint: None,
            expected: None,
            rstack: Vec::new(),
        }
    }
}

/// What a blocked task is waiting for.
#[derive(Clone)]
pub(crate) enum Wait {
    Ready,
    Join(usize),
    /// Until a message is queued or every sender is gone (or the deadline passes).
    Recv(Rc<super::builtins::channel::Chan>, Option<u64>),
    /// Until the bounded queue has room (or the receiver is gone).
    Room(Rc<super::builtins::channel::Chan>),
    /// Until the queue is empty (rendezvous channels).
    Drained(Rc<super::builtins::channel::Chan>),
    Lock(Rc<super::locks::CellState>, bool),
    Sleep(u64),
    /// `Condvar` ticket, with an optional deadline.
    Cond(Rc<super::builtins::sync::CondState>, u64, Option<u64>),
    Barrier(Rc<super::builtins::sync::BarrierState>, u64),
    /// Until the condition holds or the deadline passes (a socket of the simulated network, ADR-0032).
    Poll(Rc<dyn Fn() -> bool>, Option<u64>),
    /// Until any of these holds (`select { }`, ADR-0004).
    Any(Vec<Wait>),
}

pub(crate) struct Task {
    pub name: Option<String>,
    pub done: bool,
    wait: Wait,
    ctx: Option<Ctx>,
    /// One-thread mode: the closure of a task that has not started yet.
    start: Option<Value>,
    /// One-thread mode: the task is running or blocked somewhere on the current stack.
    started: bool,
    /// `Ok(value)` or `Err(panic message)`.
    pub result: Option<Result<Value, String>>,
    /// ADR-0004: the open `scope { }` blocks of this task, innermost last. A new task starts with the innermost scope
    /// of its spawner, so the tasks it starts outside a scope of its own belong to that scope as well.
    pub scopes: Vec<TaskList>,
}

/// The tasks started inside one `scope { }` (shared by the tasks that inherit the scope).
pub(crate) type TaskList = Rc<std::cell::RefCell<Vec<usize>>>;

struct Baton {
    current: Mutex<usize>,
    cv: Condvar,
}

impl Baton {
    fn set(&self, t: usize) {
        *self.current.lock().unwrap() = t;
        self.cv.notify_all();
    }
    fn wait_for(&self, me: usize) {
        let mut g = self.current.lock().unwrap();
        while *g != me {
            g = self.cv.wait(g).unwrap();
        }
    }
}

pub(crate) struct Sched {
    pub tasks: Vec<Task>,
    pub current: usize,
    pub seed: u64,
    rng: u64,
    /// Virtual nanoseconds since program start.
    pub clock: u64,
    baton: Arc<Baton>,
    /// An error raised on a task thread that must end the whole program (unsupported feature, exit).
    fatal: Option<RuntimeError>,
    /// Fixed wall clock, no real time (see `builtins/time.rs`).
    pub deterministic: bool,
    /// A live `wj run` (not deterministic, simulated, recorded or replayed): when the clock jumps because every
    /// task waits on time, the jump is also waited for in real time, so a program polling the outside world
    /// (a lock directory, a child process) sees it change. Elsewhere sleep stays virtual and returns at once.
    pub real_sleep: bool,
    /// Real nanoseconds spent in those waits; `mono_ns` takes them out of the real part so a sleep counts once.
    pub slept_ns: u64,
    /// Tasks are nested calls on one thread instead of OS threads (the default where there are no threads).
    pub one_thread: bool,
    /// Synchronization points passed since the last switch (see [`POLLS_PER_TURN`]).
    polls: u32,
}

impl Sched {
    pub fn new() -> Sched {
        Sched {
            tasks: vec![Task { name: Some("main".into()), done: false, wait: Wait::Ready, ctx: None, start: None, started: true, result: None, scopes: Vec::new() }],
            current: 0,
            seed: 0,
            rng: 0,
            clock: 0,
            baton: Arc::new(Baton { current: Mutex::new(0), cv: Condvar::new() }),
            fatal: None,
            deterministic: false,
            real_sleep: false,
            slept_ns: 0,
            one_thread: cfg!(target_arch = "wasm32"),
            polls: 0,
        }
    }

    pub fn set_seed(&mut self, seed: u64) {
        self.seed = seed;
        self.rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn ready(&self, w: &Wait) -> bool {
        match w {
            Wait::Ready => true,
            Wait::Join(t) => self.tasks[*t].done,
            Wait::Recv(c, dl) => c.has_message() || !c.senders_alive() || dl.is_some_and(|d| self.clock >= d),
            Wait::Room(c) => c.has_room() || !c.receiver_alive(),
            Wait::Drained(c) => !c.has_message() || !c.receiver_alive(),
            Wait::Lock(st, excl) => st.can_acquire(*excl),
            Wait::Sleep(u) => self.clock >= *u,
            Wait::Cond(cv, ticket, dl) => cv.woken(*ticket) || dl.is_some_and(|d| self.clock >= d),
            Wait::Barrier(b, gen) => b.generation() > *gen,
            Wait::Poll(f, dl) => f() || dl.is_some_and(|d| self.clock >= d),
            Wait::Any(ws) => ws.iter().any(|w| self.ready(w)),
        }
    }

    fn deadline(w: &Wait) -> Option<u64> {
        match w {
            Wait::Sleep(u) => Some(*u),
            Wait::Recv(_, d) | Wait::Cond(_, _, d) | Wait::Poll(_, d) => *d,
            Wait::Any(ws) => ws.iter().filter_map(Self::deadline).min(),
            _ => None,
        }
    }

    fn runnable(&self, except: usize) -> Vec<usize> {
        let n = self.tasks.len();
        (1..=n)
            .map(|k| (except + k) % n)
            .filter(|&t| t != except && !self.tasks[t].done && self.ready(&self.tasks[t].wait))
            .collect()
    }

    /// The next task to run when `me` cannot continue. Advances the virtual clock when everything
    /// is waiting for time. `None` = deadlock.
    fn pick(&mut self, me: usize, me_ready: bool) -> Option<usize> {
        loop {
            let mut cands = self.runnable(me);
            if me_ready || (!self.tasks[me].done && self.ready(&self.tasks[me].wait)) {
                cands.push(me);
            }
            if !cands.is_empty() {
                // seed 0: first in FIFO order after `me`; otherwise a seeded choice
                return Some(if self.seed == 0 || cands.len() == 1 {
                    cands[0]
                } else {
                    let r = self.next_rand() as usize;
                    cands[r % cands.len()]
                });
            }
            let next = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| !t.done)
                .filter_map(|(_, t)| Self::deadline(&t.wait))
                .filter(|d| *d > self.clock)
                .min();
            {
                let d = next?;
                if self.real_sleep && !self.deterministic {
                    let t = std::time::Instant::now();
                    std::thread::sleep(std::time::Duration::from_nanos(d - self.clock));
                    self.slept_ns += t.elapsed().as_nanos() as u64;
                }
                self.clock = d;
            }
        }
    }
}

impl Sched {
    /// Scopes and results held by tasks that are not currently running (reachability roots).
    pub(crate) fn parked_roots(&self) -> (Vec<&Scope>, Vec<&Value>) {
        let mut scopes = Vec::new();
        let mut vals = Vec::new();
        for t in &self.tasks {
            if let Some(c) = &t.ctx {
                scopes.push(&c.scope);
                scopes.extend(c.frames.iter());
            }
            if let Some(Ok(v)) = &t.result {
                vals.push(v);
            }
            if let Some(v) = &t.start {
                vals.push(v);
            }
        }
        (scopes, vals)
    }
}

struct SendPtr(*mut Interpreter);
unsafe impl Send for SendPtr {}
struct SendVal(Value);
unsafe impl Send for SendVal {}

impl Interpreter {
    fn take_ctx(&mut self) -> Ctx {
        Ctx {
            scope: std::mem::replace(&mut self.scope, Scope::new(0)),
            frames: std::mem::take(&mut self.frames),
            depth: std::mem::take(&mut self.depth),
            backtrace: std::mem::take(&mut self.backtrace),
            cur: self.cur.take(),
            stack_guard: self.stack_guard.take(),
            type_hint: self.type_hint.take(),
            expected: self.expected.take(),
            rstack: std::mem::take(&mut self.rstack),
        }
    }

    fn put_ctx(&mut self, c: Ctx) {
        self.scope = c.scope;
        self.frames = c.frames;
        self.depth = c.depth;
        self.backtrace = c.backtrace;
        self.cur = c.cur;
        self.stack_guard = c.stack_guard;
        self.type_hint = c.type_hint;
        self.expected = c.expected;
        self.rstack = c.rstack;
    }

    /// Hand the baton to `target` and wait until it comes back to the calling task.
    fn switch_to(&mut self, target: usize) -> R<()> {
        let me = self.sched.current;
        if target == me {
            return Ok(());
        }
        self.sched.polls = 0;
        let mine = self.take_ctx();
        self.sched.tasks[me].ctx = Some(mine);
        let theirs = self.sched.tasks[target].ctx.take().unwrap_or_else(Ctx::fresh);
        self.put_ctx(theirs);
        self.sched.current = target;
        let baton = self.sched.baton.clone();
        let p = self as *mut Interpreter;
        baton.set(target);
        baton.wait_for(me);
        // SAFETY: only the task holding the baton runs; `p` is this interpreter.
        let it = unsafe { &mut *p };
        match it.sched.fatal.clone() {
            Some(e) => Err(e.into()),
            None => Ok(()),
        }
    }

    /// Block the current task until `w` holds, running other tasks meanwhile.
    pub(crate) fn block_on(&mut self, w: Wait) -> R<()> {
        if self.sched.one_thread {
            return self.block_on_nested(w);
        }
        loop {
            if self.sched.ready(&w) {
                return Ok(());
            }
            let me = self.sched.current;
            self.sched.tasks[me].wait = w.clone();
            let next = self.sched.pick(me, false);
            let r = match next {
                Some(t) => self.switch_to(t),
                None => Err(RuntimeError::new(
                    ErrorKind::Semantic,
                    "deadlock: every thread is blocked and none is waiting for a timer (a compiled program would hang here)",
                )
                .into()),
            };
            self.sched.tasks[me].wait = Wait::Ready;
            r?;
        }
    }

    /// A synchronization point: with a non-zero schedule seed the scheduler may run another task first; with seed 0 it
    /// does so only for a task that keeps polling ([`POLLS_PER_TURN`]).
    pub(crate) fn preempt(&mut self) -> R<()> {
        if self.sched.tasks.len() < 2 {
            return Ok(());
        }
        if self.sched.seed == 0 {
            return self.end_polling_turn();
        }
        if self.sched.one_thread {
            // exploring other interleavings means suspending the running task at any synchronization point
            return Err(RuntimeError::new(
                ErrorKind::Unsupported,
                "a non-zero schedule seed would have to resume a task at a synchronization point, but tasks run as nested calls on one thread here (the browser playground)",
            )
            .into());
        }
        let me = self.sched.current;
        if self.sched.next_rand().is_multiple_of(2) {
            return Ok(());
        }
        let cands = self.sched.runnable(me);
        if cands.is_empty() {
            return self.end_polling_turn();
        }
        let t = cands[self.sched.next_rand() as usize % cands.len()];
        self.sched.tasks[me].wait = Wait::Ready;
        self.switch_to(t)
    }

    /// Count one synchronization point, and after [`POLLS_PER_TURN`] of them give the other tasks a turn. Not in
    /// one-thread mode, where a task started here could not be suspended again.
    fn end_polling_turn(&mut self) -> R<()> {
        if self.sched.one_thread {
            return Ok(());
        }
        self.sched.polls += 1;
        if self.sched.polls < POLLS_PER_TURN {
            return Ok(());
        }
        self.sched.polls = 0;
        let me = self.sched.current;
        if let Some(&t) = self.sched.runnable(me).first() {
            self.sched.tasks[me].wait = Wait::Ready;
            return self.switch_to(t);
        }
        let waits_for_time =
            |(i, t): (usize, &Task)| i != me && !t.done && Sched::deadline(&t.wait).is_some();
        if self.sched.tasks.iter().enumerate().any(waits_for_time) {
            let until = self.sched.clock.saturating_add(POLL_TURN_NS);
            return self.block_on(Wait::Sleep(until));
        }
        Ok(())
    }

    /// `thread::yield_now()`: let every other runnable task go first (FIFO), then continue.
    pub(crate) fn yield_now(&mut self) -> R<()> {
        let me = self.sched.current;
        let cands = self.sched.runnable(me);
        if self.sched.one_thread {
            return match cands.first() {
                Some(&t) if !self.sched.tasks[t].started => self.run_chain(t, me),
                Some(&t) => Err(self.needs_suspension(t)),
                None => Ok(()),
            };
        }
        if let Some(&t) = cands.first() {
            self.sched.tasks[me].wait = Wait::Ready;
            self.switch_to(t)?;
        }
        Ok(())
    }

    pub(crate) fn sleep_ns(&mut self, ns: u64) -> R<()> {
        // output printed before a wait is visible during it
        self.flush();
        let until = self.sched.clock.saturating_add(ns);
        self.block_on(Wait::Sleep(until))
    }

    /// Start a new task running `f()`; it first runs when the spawner blocks (or yields).
    pub(crate) fn spawn_task(&mut self, f: Value, name: Option<String>) -> R<usize> {
        self.preempt()?;
        let id = self.sched.tasks.len();
        let scopes: Vec<TaskList> = self.sched.tasks[self.sched.current].scopes.last().cloned().into_iter().collect();
        if self.sched.one_thread {
            self.sched.tasks.push(Task { name, done: false, wait: Wait::Ready, ctx: None, start: Some(f), started: false, result: None, scopes });
            return Ok(id);
        }
        self.sched.tasks.push(Task { name, done: false, wait: Wait::Ready, ctx: Some(Ctx::fresh()), start: None, started: true, result: None, scopes });
        let baton = self.sched.baton.clone();
        let ptr = SendPtr(self as *mut Interpreter);
        let fv = SendVal(f);
        let spawned = std::thread::Builder::new().stack_size(TASK_STACK).spawn(move || {
            let (ptr, fv) = (ptr, fv);
            baton.wait_for(id);
            // SAFETY: we hold the baton.
            let it = unsafe { &mut *ptr.0 };
            let here = 0u8;
            it.stack_guard = Some((&here as *const u8 as usize, TASK_STACK - TASK_STACK_HEADROOM));
            let r = it.call_value(&fv.0, vec![]);
            drop(fv);
            it.finish_task(id, r);
        });
        if let Err(e) = spawned {
            return Err(RuntimeError::new(ErrorKind::Unsupported, format!("cannot start a thread: {e}")).into());
        }
        Ok(id)
    }

    /// Record the outcome of task `id` (running on its own thread) and pass the baton on.
    fn finish_task(&mut self, id: usize, r: R) {
        self.record_outcome(id, r);
        let next = if self.sched.fatal.is_some() { Some(0) } else { self.sched.pick(id, false) };
        let target = match next {
            Some(t) => t,
            None => {
                self.sched.fatal = Some(RuntimeError::new(ErrorKind::Semantic, "deadlock: every thread is blocked"));
                0
            }
        };
        let theirs = self.sched.tasks[target].ctx.take().unwrap_or_else(Ctx::fresh);
        let _discard = self.take_ctx();
        self.put_ctx(theirs);
        self.sched.current = target;
        let baton = self.sched.baton.clone();
        baton.set(target);
    }

    /// Store the outcome of task `id` and mark it done; a panic is reported on stderr, any other error ends the program.
    fn record_outcome(&mut self, id: usize, r: R) {
        let outcome = match r {
            Ok(v) => Ok(v),
            Err(super::error::Ctl::Return(v)) => Ok(v),
            Err(super::error::Ctl::Err(e)) if e.kind == ErrorKind::Panic => {
                let name = self.sched.tasks[id].name.clone().unwrap_or_else(|| "<unnamed>".into());
                let text = self.annotate(*e.clone()).render().replacen("thread 'main'", &format!("thread '{}'", name), 1);
                self.write_err(&format!("{}\n", text.trim_end()));
                Err(e.message.clone())
            }
            Err(super::error::Ctl::Err(e)) => {
                self.sched.fatal = Some(self.annotate(*e));
                Err("fatal".to_string())
            }
            Err(_) => Ok(Value::Unit),
        };
        self.sched.tasks[id].result = Some(outcome);
        self.sched.tasks[id].done = true;
    }

    /// One-thread mode of `block_on`: while `w` does not hold, run the task the schedule picks as a nested call.
    fn block_on_nested(&mut self, w: Wait) -> R<()> {
        loop {
            if self.sched.ready(&w) {
                return Ok(());
            }
            let me = self.sched.current;
            self.sched.tasks[me].wait = w.clone();
            let r = match self.sched.pick(me, false) {
                Some(t) if t == me => Ok(()),
                Some(t) if !self.sched.tasks[t].started => self.run_chain(t, me),
                Some(t) => Err(self.needs_suspension(t)),
                None => Err(RuntimeError::new(
                    ErrorKind::Semantic,
                    "deadlock: every thread is blocked and none is waiting for a timer (a compiled program would hang here)",
                )
                .into()),
            };
            self.sched.tasks[me].wait = Wait::Ready;
            r?;
        }
    }

    /// One-thread mode: run `first` (a task that has not started) on top of the current stack, then whichever task the
    /// schedule picks after each one that finishes, until the pick is `parent`, the task whose stack this is.
    fn run_chain(&mut self, first: usize, parent: usize) -> R<()> {
        let mine = self.take_ctx();
        let (guard, depth) = (mine.stack_guard, mine.depth);
        self.sched.tasks[parent].ctx = Some(mine);
        let mut t = first;
        let outcome: R<()> = loop {
            let mut fresh = Ctx::fresh();
            fresh.stack_guard = guard; // same stack, same budget
            fresh.depth = depth;
            let _previous = self.take_ctx();
            self.put_ctx(fresh);
            self.sched.current = t;
            self.sched.tasks[t].started = true;
            let f = self.sched.tasks[t].start.take().unwrap_or(Value::Unit);
            let r = self.call_value(&f, vec![]);
            drop(f);
            self.record_outcome(t, r);
            if let Some(e) = self.sched.fatal.clone() {
                break Err(e.into());
            }
            match self.sched.pick(t, false) {
                Some(p) if p == parent => break Ok(()),
                Some(x) if !self.sched.tasks[x].started => t = x,
                Some(x) => break Err(self.needs_suspension(x)),
                None => {
                    break Err(RuntimeError::new(ErrorKind::Semantic, "deadlock: every thread is blocked").into());
                }
            }
        };
        let _finished = self.take_ctx();
        if let Some(mine) = self.sched.tasks[parent].ctx.take() {
            self.put_ctx(mine);
        }
        self.sched.current = parent;
        outcome
    }

    /// One-thread mode: the schedule would resume task `t`, which is blocked further down this stack.
    fn needs_suspension(&self, t: usize) -> super::error::Ctl {
        let name = self.sched.tasks[t].name.clone().unwrap_or_else(|| format!("#{t}"));
        RuntimeError::new(
            ErrorKind::Unsupported,
            format!(
                "task '{name}' would have to resume now, but tasks run as nested calls on one thread here (the browser playground); \
                 `wj run` runs this program with the schedule it asks for"
            ),
        )
        .into()
    }

    pub(crate) fn task_result(&mut self, id: usize) -> Result<Value, String> {
        match self.sched.tasks[id].result.take() {
            Some(r) => r,
            None => Err("thread result already taken".into()),
        }
    }
}
