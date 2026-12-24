//! `@property_test` in the interpreter: the same expansion the compiled `wj test` uses (`property_test_with_gen<N>`):
//! `iterations` cases (the decorator's first argument, `iterations=N` or `cases: N`; 100 without one), each case
//! drawing every parameter uniformly from its type (`rand::random::<T>()`), the body run once per case, the first
//! failing case ends the test. Compiled draws from the thread RNG and does not shrink; neither does this.
//!
//! The seed is the decorator's `seed=N` when it has one, `0x5EED` under deterministic time (`wj run --deterministic`; in a simulation, which
//! seeds the interpreter RNG: then one drawn from the world's seed), and a fresh random one otherwise. A failure names it, so the failing cases can be
//! drawn again.

use super::engine::{FuncDef, Interpreter};
use super::error::{ErrorKind, RuntimeError};
use super::int::IntTy;
use super::value::{FloatTy, Value};
use crate::parser::Type;
use rand::{Rng, SeedableRng};
use std::rc::Rc;

/// The seed a deterministic run uses (the same as `std::random`).
const DETERMINISTIC_SEED: u64 = 0x5EED;

fn unsupported(msg: String) -> RuntimeError {
    RuntimeError::new(ErrorKind::Unsupported, msg)
}

/// One value of `t` drawn uniformly (`rand::random::<T>()`): every bit pattern of an integer, `[0, 1)` for a float.
fn draw(rng: &mut rand::rngs::StdRng, t: &Type) -> Result<Value, RuntimeError> {
    if let Some(ty) = IntTy::from_type(t) {
        // a `u128` is held in an `i128`, so it draws 127 bits
        let bits = if ty == IntTy::U128 { 127 } else { ty.bits() };
        let raw: u128 = if bits == 128 {
            rng.gen()
        } else {
            rng.gen::<u128>() & ((1u128 << bits) - 1)
        };
        let signed = matches!(
            ty,
            IntTy::I8
                | IntTy::I16
                | IntTy::I32
                | IntTy::I64
                | IntTy::I128
                | IntTy::Isize
                | IntTy::Lit
        );
        let v = if signed && bits < 128 && raw >> (bits - 1) == 1 {
            raw as i128 - (1i128 << bits)
        } else {
            raw as i128
        };
        return Ok(Value::Int(v, ty));
    }
    match t {
        Type::Float => Ok(Value::Float(rng.gen::<f64>(), FloatTy::F64)),
        Type::Bool => Ok(Value::Bool(rng.gen())),
        Type::Custom(n) if n == "f64" => Ok(Value::Float(rng.gen::<f64>(), FloatTy::F64)),
        Type::Custom(n) if n == "f32" => Ok(Value::Float(f64::from(rng.gen::<f32>()), FloatTy::F32)),
        Type::Custom(n) if n == "bool" => Ok(Value::Bool(rng.gen())),
        Type::Custom(n) if n == "char" => Ok(Value::Char(rng.gen())),
        Type::Tuple(items) => {
            let vals = items.iter().map(|i| draw(rng, i)).collect::<Result<Vec<_>, _>>()?;
            Ok(Value::tuple(vals))
        }
        other => Err(unsupported(format!(
            "`@property_test` draws its inputs with `rand::random`, which has no generator for `{other:?}` (compiled `wj test` fails to build too); use an integer, float, bool or char parameter"
        ))),
    }
}

impl Interpreter {
    /// Run `f` (decorated `@property_test`) for its cases. Records the count in `property_cases`.
    pub(crate) fn run_property_test(&mut self, f: &Rc<FuncDef>) -> Result<(), RuntimeError> {
        let dec = f
            .decorators
            .iter()
            .find(|d| d.name == "property_test")
            .expect("a property test");
        let mut cases: usize = 100;
        let mut seed: Option<u64> = None;
        for (i, (key, e)) in dec.arguments.iter().enumerate() {
            let v = self.eval(e).map_err(|c| self.ctl_to_error(c))?;
            let Value::Int(n, _) = v else {
                return Err(unsupported(format!(
                    "`@property_test` argument `{key}` must be an integer"
                )));
            };
            if key == "seed" {
                seed = Some(n as u64);
            } else if i == 0 {
                cases = usize::try_from(n).map_err(|_| {
                    unsupported(format!("`@property_test` case count {n} is out of range"))
                })?;
            }
        }
        let seed = seed.unwrap_or_else(|| match self.rng.as_mut() {
            // a simulated world (`--simulate --seed N`): derived from the world's seed, so the same world draws the same cases
            Some(world) if self.sched.deterministic => world.gen::<u64>(),
            _ if self.sched.deterministic => DETERMINISTIC_SEED,
            _ => rand::random::<u64>(),
        });
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        self.property_cases = Some(cases);
        for case in 1..=cases {
            let args = f
                .params
                .iter()
                .map(|p| draw(&mut rng, &p.type_))
                .collect::<Result<Vec<_>, _>>()?;
            let shown = args
                .iter()
                .map(|a| self.debug_string(a).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ");
            let r = self.call_func(f, args, None);
            if let Err(mut e) = self.finish(r) {
                // a limit or a stop is the run's, not the property's: it passes through untouched
                if e.kind != ErrorKind::Limit {
                    e.message = format!("Property test failed on iteration {case}/{cases} (seed {seed}, inputs ({shown})): {}", e.message);
                }
                return Err(e);
            }
        }
        Ok(())
    }
}
