//! `Rc`/`Arc`/`Weak` and the interior-mutability cells (`RefCell`, `Cell`, `Mutex`, `RwLock`).
//!
//! `Rc` is a shared slot; strong/weak counts are answered by reachability (`heap.rs`), so they
//! follow variables going out of scope and `drop(x)`. Borrow-state panics (`already borrowed`) and
//! mutex poisoning are not modeled: `borrow_mut()`/`lock()` always succeed.

use super::*;
use crate::interpreter::locks::{CellState, GuardToken};
use crate::interpreter::sched::Wait;

/// The argument with `&`-style references followed but an `Rc` kept as is.
fn raw(args: &[Value], i: usize, what: &str) -> R<Value> {
    let mut v = args.get(i).cloned().ok_or_else(|| semantic(format!("`{}` is missing argument {}", what, i + 1)))?;
    while let Value::Ref(p) = v {
        v = p.read()?;
    }
    Ok(v)
}

fn rc_slot(v: &Value, what: &str) -> R<Slot> {
    match v {
        Value::Rc(s) => Ok(s.clone()),
        other => Err(semantic(format!("`{}` expects an Rc/Arc, found {}", what, other.type_name()))),
    }
}

fn new_slot(v: Value) -> Slot {
    Rc::new(RefCell::new(v))
}

pub fn register(r: &mut Registry) {
    for t in ["Rc", "Arc", "Weak", "RefCell", "Cell", "Mutex", "RwLock"] {
        r.type_name(t);
    }
    r.shape("Weak", Shape::Weak);
    for k in [
        CellKind::RefCell,
        CellKind::Cell,
        CellKind::Mutex,
        CellKind::RwLock,
    ] {
        r.shape(k.name(), Shape::Cell(k));
    }
    for n in ["Rc::new", "Arc::new"] {
        r.func(n, |_, a| Ok(Value::Rc(new_slot(raw(&a, 0, "new")?))));
    }
    for n in ["Rc::clone", "Arc::clone"] {
        r.func(n, |_, a| {
            let v = raw(&a, 0, "clone")?;
            rc_slot(&v, "Rc::clone")?;
            Ok(v)
        });
    }
    for n in ["Rc::strong_count", "Arc::strong_count"] {
        r.func(n, |it, a| Ok(Value::usize(it.strong_count(&rc_slot(&raw(&a, 0, "strong_count")?, "strong_count")?))));
    }
    for n in ["Rc::weak_count", "Arc::weak_count"] {
        r.func(n, |it, a| Ok(Value::usize(it.weak_count(&rc_slot(&raw(&a, 0, "weak_count")?, "weak_count")?))));
    }
    for n in ["Rc::ptr_eq", "Arc::ptr_eq"] {
        r.func(n, |_, a| {
            let (x, y) = (rc_slot(&raw(&a, 0, "ptr_eq")?, "ptr_eq")?, rc_slot(&raw(&a, 1, "ptr_eq")?, "ptr_eq")?);
            Ok(Value::Bool(Rc::ptr_eq(&x, &y)))
        });
    }
    for n in ["Rc::downgrade", "Arc::downgrade"] {
        r.func(n, |_, a| Ok(Value::Weak(Rc::downgrade(&rc_slot(&raw(&a, 0, "downgrade")?, "downgrade")?))));
    }
    {
        let n = "Weak::new";
        r.func(n, |_, _| Ok(Value::Weak(std::rc::Weak::new())));
    }
    for n in ["Rc::try_unwrap", "Arc::try_unwrap"] {
        r.func(n, |it, a| {
            let v = raw(&a, 0, "try_unwrap")?;
            let slot = rc_slot(&v, "try_unwrap")?;
            if it.strong_count(&slot) <= 1 {
                let inner = slot.borrow().clone();
                Ok(Value::ok(inner))
            } else {
                Ok(Value::err(v))
            }
        });
    }
    for n in ["Rc::get_mut", "Arc::get_mut"] {
        r.func(n, |it, a| {
            let v = raw(&a, 0, "get_mut")?;
            let slot = rc_slot(&v, "get_mut")?;
            Ok(if it.strong_count(&slot) <= 1 && it.weak_count(&slot) == 0 {
                Value::some(Value::Ref(Box::new(Place::of_slot(slot))))
            } else {
                Value::none()
            })
        });
    }
    for n in ["Rc::make_mut", "Arc::make_mut"] {
        r.func(n, |it, a| {
            // the argument is `&mut rc`: a place holding the Rc
            let place = match a.first() {
                Some(Value::Ref(p)) => p.clone(),
                _ => return Err(semantic("`make_mut` needs `&mut` of an Rc")),
            };
            let slot = rc_slot(&place.read()?, "make_mut")?;
            if it.strong_count(&slot) <= 1 {
                return Ok(Value::Ref(Box::new(Place::of_slot(slot))));
            }
            // shared: clone the contents into a fresh allocation owned by this handle
            let inner = slot.borrow().clone();
            let fresh = new_slot(it.fresh_identities(&inner));
            place.write(Value::Rc(fresh.clone()))?;
            Ok(Value::Ref(Box::new(Place::of_slot(fresh))))
        });
    }
    r.func("RefCell::new", |_, a| Ok(new_cell(CellKind::RefCell, raw(&a, 0, "new")?)));
    r.func("Cell::new", |_, a| Ok(new_cell(CellKind::Cell, raw(&a, 0, "new")?)));
    r.func("Mutex::new", |_, a| Ok(new_cell(CellKind::Mutex, raw(&a, 0, "new")?)));
    r.func("RwLock::new", |_, a| Ok(new_cell(CellKind::RwLock, raw(&a, 0, "new")?)));

    r.pure(Kind::Rc, "upgrade", |it, v, _| match v {
        Value::Weak(w) => {
            let _ = it;
            Ok(Value::option(w.upgrade().map(Value::Rc)))
        }
        _ => Err(semantic("`upgrade` needs a Weak")),
    });
    r.pure(Kind::Rc, "clone", |_, v, _| Ok(v.clone()));
    register_cells(r);
    register_sync_fns(r);
}

fn new_cell(k: CellKind, v: Value) -> Value {
    Value::Cell(k, new_slot(v), Rc::new(CellState::default()))
}

fn cell_parts(v: &Value) -> R<(CellKind, Slot, Rc<CellState>)> {
    match v {
        Value::Cell(k, s, st) => Ok((*k, s.clone(), st.clone())),
        other => Err(semantic(format!("expected a cell, found {}", other.type_name()))),
    }
}

fn cell_slot(v: &Value) -> R<(CellKind, Slot)> {
    cell_parts(v).map(|(k, s, _)| (k, s))
}

fn guard(slot: Slot, tok: Rc<GuardToken>) -> Value {
    Value::Ref(Box::new(Place { slot, path: Vec::new(), guard: Some(tok) }))
}

fn plain_ref(slot: Slot) -> Value {
    Value::Ref(Box::new(Place::of_slot(slot)))
}

fn borrow(v: &Value, exclusive: bool) -> Result<Value, &'static str> {
    let (_, slot, st) = cell_parts(v).map_err(|_| "not a cell")?;
    if exclusive && st.any_held() {
        return Err("already borrowed: BorrowMutError");
    }
    if !exclusive && st.exclusively_held() {
        return Err("already mutably borrowed: BorrowError");
    }
    Ok(guard(slot, st.acquire(exclusive)))
}

/// `Mutex::lock` / `RwLock::read|write`: wait (running other threads) until the lock is free.
fn lock(it: &mut Interpreter, v: &Value, exclusive: bool) -> R {
    let (g, poisoned) = lock_guard(it, v, exclusive)?;
    // a lock whose holder panicked still hands out the guard, wrapped in `PoisonError`
    Ok(if poisoned {
        Value::err(poison_error(g))
    } else {
        Value::ok(g)
    })
}

/// The guard and whether the lock is poisoned.
fn lock_guard(it: &mut Interpreter, v: &Value, exclusive: bool) -> R<(Value, bool)> {
    let (_, slot, st) = cell_parts(v)?;
    it.preempt()?;
    it.block_on(Wait::Lock(st.clone(), exclusive))?;
    let tok = st.acquire(exclusive);
    tok.poisons.set(exclusive);
    Ok((guard(slot, tok), st.poisoned.get()))
}

/// The lock a `windjammer_runtime::sync` free function names: the cell itself, or the cell inside its `Arc`s
/// (Rust's deref coercion). Any other value, or the other kind of lock, is refused as the compiled build refuses it.
fn lock_arg(a: &[Value], want: CellKind, what: &str) -> R<Value> {
    let mut v = raw(a, 0, what)?;
    while let Value::Rc(s) = v {
        v = s.borrow().clone();
    }
    match &v {
        Value::Cell(k, ..) if *k == want => Ok(v),
        other => Err(semantic(format!(
            "`{what}` expects a {want:?}, found {}",
            other.type_name()
        ))),
    }
}

/// `sync::lock`/`read`/`write`: the guard, or on poison the panic of the runtime's `.expect("<kind> poisoned")`.
fn lock_or_panic(it: &mut Interpreter, a: &[Value], k: CellKind, exclusive: bool, what: &str) -> R {
    let cell = lock_arg(a, k, what)?;
    let (g, poisoned) = lock_guard(it, &cell, exclusive)?;
    if poisoned {
        return Err(panic_ctl(format!("{k:?} poisoned: PoisonError {{ .. }}")));
    }
    Ok(g)
}

/// `sync::try_lock`/`try_read`/`try_write`: `Some(guard)`, or `None` when the lock is held or poisoned (the runtime's `.ok()`).
fn try_guard(it: &mut Interpreter, a: &[Value], k: CellKind, exclusive: bool, what: &str) -> R {
    let cell = lock_arg(a, k, what)?;
    it.preempt()?;
    let (_, slot, st) = cell_parts(&cell)?;
    if st.poisoned.get() || !st.can_acquire(exclusive) {
        return Ok(Value::option(None));
    }
    let tok = st.acquire(exclusive);
    tok.poisons.set(exclusive);
    Ok(Value::option(Some(guard(slot, tok))))
}

/// The free functions of `windjammer_runtime::sync` that build and take locks.
fn register_sync_fns(r: &mut Registry) {
    r.func("sync::arc", |_, a| {
        Ok(Value::Rc(new_slot(raw(&a, 0, "sync::arc")?)))
    });
    r.func("sync::mutex", |_, a| {
        Ok(new_cell(CellKind::Mutex, raw(&a, 0, "sync::mutex")?))
    });
    r.func("sync::rwlock", |_, a| {
        Ok(new_cell(CellKind::RwLock, raw(&a, 0, "sync::rwlock")?))
    });
    r.func("sync::arc_mutex", |_, a| {
        Ok(Value::Rc(new_slot(new_cell(
            CellKind::Mutex,
            raw(&a, 0, "sync::arc_mutex")?,
        ))))
    });
    r.func("sync::arc_rwlock", |_, a| {
        Ok(Value::Rc(new_slot(new_cell(
            CellKind::RwLock,
            raw(&a, 0, "sync::arc_rwlock")?,
        ))))
    });
    r.func("sync::lock", |it, a| {
        lock_or_panic(it, &a, CellKind::Mutex, true, "sync::lock")
    });
    r.func("sync::read", |it, a| {
        lock_or_panic(it, &a, CellKind::RwLock, false, "sync::read")
    });
    r.func("sync::write", |it, a| {
        lock_or_panic(it, &a, CellKind::RwLock, true, "sync::write")
    });
    r.func("sync::try_lock", |it, a| {
        try_guard(it, &a, CellKind::Mutex, true, "sync::try_lock")
    });
    r.func("sync::try_read", |it, a| {
        try_guard(it, &a, CellKind::RwLock, false, "sync::try_read")
    });
    r.func("sync::try_write", |it, a| {
        try_guard(it, &a, CellKind::RwLock, true, "sync::try_write")
    });
}

/// `PoisonError<Guard>`: Debug `PoisonError { .. }`; `into_inner`/`get_ref`/`get_mut` give the guard.
struct PoisonErrorObj(Value);
impl crate::interpreter::native::Native for PoisonErrorObj {
    fn type_name(&self) -> &'static str {
        "PoisonError"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn for_each_value(&self, f: &mut dyn FnMut(&Value)) {
        f(&self.0)
    }
    fn debug(&self) -> String {
        "PoisonError { .. }".into()
    }
    fn display(&self) -> Option<String> {
        Some("poisoned lock: another task failed inside".into())
    }
}

fn poison_error(inner: Value) -> Value {
    Value::Native(Rc::new(PoisonErrorObj(inner)))
}

fn register_cells(r: &mut Registry) {
    r.pure(Kind::Cell, "borrow", |_, v, _| borrow(v, false).map_err(panic_ctl));
    r.pure(Kind::Cell, "borrow_mut", |_, v, _| borrow(v, true).map_err(panic_ctl));
    r.pure(Kind::Cell, "try_borrow", |_, v, _| {
        Ok(match borrow(v, false) {
            Ok(g) => Value::ok(g),
            Err(_) => Value::err(Value::str("BorrowError")),
        })
    });
    r.pure(Kind::Cell, "try_borrow_mut", |_, v, _| {
        Ok(match borrow(v, true) {
            Ok(g) => Value::ok(g),
            Err(_) => Value::err(Value::str("BorrowMutError")),
        })
    });
    r.pure(Kind::Cell, "get_mut", |_, v, _| Ok(plain_ref(cell_slot(v)?.1)));
    r.pure(Kind::Cell, "lock", |it, v, _| lock(it, v, true));
    r.pure(Kind::Cell, "write", |it, v, _| lock(it, v, true));
    r.pure(Kind::Cell, "read", |it, v, _| lock(it, v, false));
    r.pure(Kind::Cell, "try_lock", |it, v, _| {
        it.preempt()?;
        let (_, slot, st) = cell_parts(v)?;
        Ok(if st.can_acquire(true) {
            let tok = st.acquire(true);
            tok.poisons.set(true);
            let g = guard(slot, tok);
            if st.poisoned.get() {
                Value::err(Value::enum_val("TryLockError", "Poisoned", 1, Payload::Tuple(vec![poison_error(g)])))
            } else {
                Value::ok(g)
            }
        } else {
            Value::err(Value::enum_val("TryLockError", "WouldBlock", 0, Payload::Unit))
        })
    });
    r.pure(Kind::Cell, "get", |_, v, _| Ok(cell_slot(v)?.1.borrow().clone()));
    r.pure(Kind::Cell, "set", |_, v, a| {
        *cell_slot(v)?.1.borrow_mut() = arg(&a, 0, "set")?;
        Ok(Value::Unit)
    });
    r.pure(Kind::Cell, "replace", |_, v, a| {
        Ok(std::mem::replace(&mut *cell_slot(v)?.1.borrow_mut(), arg(&a, 0, "replace")?))
    });
    r.pure(Kind::Cell, "swap", |it, v, a| {
        let (k, slot) = cell_slot(v)?;
        if k == CellKind::Atomic {
            it.preempt()?;
            return Ok(std::mem::replace(&mut *slot.borrow_mut(), arg(&a, 0, "swap")?));
        }
        let (_, other) = cell_slot(&raw(&a, 0, "swap")?)?;
        std::mem::swap(&mut *slot.borrow_mut(), &mut *other.borrow_mut());
        Ok(Value::Unit)
    });
    r.pure(Kind::Cell, "take", |it, v, _| {
        let slot = cell_slot(v)?.1;
        let old = slot.borrow().clone();
        let fresh = it.default_like(&old)?;
        *slot.borrow_mut() = fresh;
        Ok(old)
    });
    r.pure(Kind::Cell, "into_inner", |_, v, _| {
        let (k, slot, st) = cell_parts(v)?;
        let inner = slot.borrow().clone();
        Ok(match k {
            CellKind::Mutex | CellKind::RwLock if st.poisoned.get() => Value::err(poison_error(inner)),
            CellKind::Mutex | CellKind::RwLock => Value::ok(inner),
            _ => inner,
        })
    });
    r.pure(Kind::Cell, "is_poisoned", |_, v, _| Ok(Value::Bool(cell_parts(v)?.2.poisoned.get())));
    r.pure(Kind::Cell, "clear_poison", |_, v, _| {
        cell_parts(v)?.2.poisoned.set(false);
        Ok(Value::Unit)
    });
    for n in ["into_inner", "get_ref", "get_mut"] {
        r.native("PoisonError", n, |_, v, _| {
            Ok(crate::interpreter::native::downcast::<PoisonErrorObj>(v).map(|p| p.0.clone()).unwrap_or(Value::Unit))
        });
    }
    // cloning a cell copies its contents into a new, unshared cell
    r.pure(Kind::Cell, "clone", |it, v, _| {
        let (k, slot) = cell_slot(v)?;
        let inner = slot.borrow().clone();
        Ok(new_cell(k, it.fresh_identities(&inner)))
    });
}
