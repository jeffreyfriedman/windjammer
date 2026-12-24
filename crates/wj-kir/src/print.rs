//! The printer of the text form.
//!
//! The text form is canonical: one statement per line, two spaces of indent per region, single spaces between words,
//! no blank lines and no comments. Integers are decimal without leading zeros; a float constant is its bit pattern
//! in hex with one digit per 4 bits of its type, so every constant (signed zeros and NaN payloads included) comes
//! back bit for bit. For every kernel that passes `validate`, `parse(&print(k)) == Ok(k)`; for every text that
//! parses, `print(&parse(t)?) == t`.
//!
//! ```text
//! kir 2
//! kernel saxpy
//! profile exact
//! group 64 1 1
//! mem @0 device f32 1024 read
//! mem @1 device f32 1024 read_write
//! param $0 f32
//! body {
//!   %0 = builtin lane.x
//!   %1 = load @0 [%0]
//!   ...
//!   yield
//! }
//! ```

use std::fmt::Write;

use crate::ir::*;
use crate::names::{self, name};
use crate::types::{Frag, Scalar, Ty};

/// The text form of `k`.
pub fn print(k: &Kernel) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
    };
    p.kernel(k);
    p.out
}

/// The spelling of a type, as the text form writes it.
pub fn ty_name(t: Ty) -> String {
    match t {
        Ty::Scalar(s) => names::scalar(s),
        Ty::Frag(f) => frag(f),
    }
}

fn frag(f: Frag) -> String {
    format!(
        "frag<{},{},{}x{}>",
        name(names::ROLES, f.role),
        names::scalar(f.elem),
        f.rows,
        f.cols
    )
}

/// Hex digits of a float constant of `s`.
pub(crate) fn hex_digits(s: Scalar) -> usize {
    s.bits().div_ceil(4) as usize
}

fn profile(p: Profile) -> String {
    match p {
        Profile::Exact => "exact".into(),
        Profile::IntExact => "int-exact".into(),
        Profile::FmaOk => "fma_ok".into(),
        Profile::MmaF16Acc { chunk } => format!("mma_f16acc<{chunk}>"),
        Profile::Fast => "fast".into(),
    }
}

fn builtin(b: Builtin) -> String {
    let axis = |a| name(names::AXES, a);
    match b {
        Builtin::Lane(a) => format!("lane.{}", axis(a)),
        Builtin::Group(a) => format!("group.{}", axis(a)),
        Builtin::GroupSize(a) => format!("group_size.{}", axis(a)),
        Builtin::Groups(a) => format!("groups.{}", axis(a)),
        Builtin::SubgroupLane => "subgroup_lane".into(),
        Builtin::SubgroupSize => "subgroup_size".into(),
    }
}

fn lit(s: Scalar, l: Lit) -> String {
    match l {
        Lit::Bool(b) => b.to_string(),
        Lit::Int(i) => i.to_string(),
        Lit::Bits(b) => format!("0x{b:0w$x}", w = hex_digits(s)),
    }
}

fn vals(vs: &[Val]) -> String {
    vs.iter()
        .map(|v| format!("%{}", v.0))
        .collect::<Vec<_>>()
        .join(" ")
}

struct Printer {
    out: String,
    indent: usize,
}

impl Printer {
    fn line(&mut self, text: &str) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn kernel(&mut self, k: &Kernel) {
        self.line("kir 2");
        self.line(&format!("kernel {}", k.name));
        self.line(&format!("profile {}", profile(k.profile)));
        self.line(&format!(
            "group {} {} {}",
            k.group[0], k.group[1], k.group[2]
        ));
        if let Some(n) = k.subgroup {
            self.line(&format!("subgroup {n}"));
        }
        for (i, m) in k.mems.iter().enumerate() {
            self.line(&format!(
                "mem @{i} {} {} {} {}",
                name(names::SPACES, m.space),
                names::scalar(m.elem),
                m.len,
                name(names::ACCESSES, m.access)
            ));
        }
        for (i, p) in k.params.iter().enumerate() {
            self.line(&format!("param ${i} {}", names::scalar(*p)));
        }
        self.line("body {");
        self.region(&k.body);
        self.line("}");
    }

    fn region(&mut self, r: &Region) {
        self.indent += 1;
        for s in &r.stmts {
            self.stmt(s);
        }
        if r.yields.is_empty() {
            self.line("yield");
        } else {
            self.line(&format!("yield {}", vals(&r.yields)));
        }
        self.indent -= 1;
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { dst, op } => {
                let text = op_text(op);
                self.line(&format!("%{} = {text}", dst.0));
            }
            Stmt::Store { mem, index, value } => {
                self.line(&format!("store @{} [%{}] %{}", mem.0, index.0, value.0))
            }
            Stmt::AtomicStore {
                order,
                scope,
                mem,
                index,
                value,
            } => self.line(&format!(
                "atomic_store {} {} @{} [%{}] %{}",
                name(names::ORDERS, *order),
                name(names::SCOPES, *scope),
                mem.0,
                index.0,
                value.0
            )),
            Stmt::FragStore {
                mem,
                index,
                stride,
                frag,
            } => self.line(&format!(
                "frag_store @{} [%{}] stride %{} %{}",
                mem.0, index.0, stride.0, frag.0
            )),
            Stmt::Barrier(scope) => self.line(&format!("barrier {}", name(names::SCOPES, *scope))),
            Stmt::Fence { order, scope } => self.line(&format!(
                "fence {} {}",
                name(names::ORDERS, *order),
                name(names::SCOPES, *scope)
            )),
            Stmt::Fault { code, cond } => self.line(&format!("fault {code} %{}", cond.0)),
            Stmt::If {
                results,
                cond,
                then_region,
                else_region,
            } => {
                self.line(&format!("{}if %{} {{", defs(results), cond.0));
                self.region(then_region);
                self.line("} else {");
                self.region(else_region);
                self.line("}");
            }
            Stmt::Loop {
                results,
                var,
                lo,
                hi,
                step,
                carries,
                body,
            } => {
                let mut head = format!(
                    "{}loop %{} from %{} to %{} step {step}",
                    defs(results),
                    var.0,
                    lo.0,
                    hi.0
                );
                for c in carries {
                    let _ = write!(head, " carry %{} init %{}", c.param.0, c.init.0);
                }
                head.push_str(" {");
                self.line(&head);
                self.region(body);
                self.line("}");
            }
        }
    }
}

/// `"%a %b = "`, or nothing for no results.
fn defs(results: &[Val]) -> String {
    if results.is_empty() {
        String::new()
    } else {
        format!("{} = ", vals(results))
    }
}

fn op_text(op: &Op) -> String {
    match *op {
        Op::Const(s, l) => format!("const {} {}", names::scalar(s), lit(s, l)),
        Op::Param(p) => format!("param ${}", p.0),
        Op::Builtin(b) => format!("builtin {}", builtin(b)),
        Op::Unary(u, a) => format!("{} %{}", name(names::UNOPS, u), a.0),
        Op::Binary(b, x, y) => format!("{} %{} %{}", name(names::BINOPS, b), x.0, y.0),
        Op::Cmp(c, x, y) => format!("cmp {} %{} %{}", name(names::CMPOPS, c), x.0, y.0),
        Op::Select(c, a, b) => format!("select %{} %{} %{}", c.0, a.0, b.0),
        Op::Convert { to, mode, src } => {
            let mode = match mode {
                None => String::new(),
                Some(Mode::NearestEven) => "nearest_even ".into(),
                Some(Mode::TowardZero) => "toward_zero ".into(),
                Some(Mode::Wrap) => "wrap ".into(),
                Some(Mode::Stochastic(r)) => format!("stochastic %{} ", r.0),
            };
            format!("convert {} {mode}%{}", names::scalar(to), src.0)
        }
        Op::Load { mem, index } => format!("load @{} [%{}]", mem.0, index.0),
        Op::Atomic {
            op,
            order,
            scope,
            mem,
            index,
            value,
        } => {
            let atomic_scope = name(names::SCOPES, scope);
            format!(
                "atomic {} {} {atomic_scope} @{} [%{}] %{}",
                name(names::ATOMICS, op),
                name(names::ORDERS, order),
                mem.0,
                index.0,
                value.0
            )
        }
        Op::AtomicCas {
            order,
            scope,
            mem,
            index,
            expected,
            value,
        } => format!(
            "atomic_cas {} {} @{} [%{}] %{} %{}",
            name(names::ORDERS, order),
            name(names::SCOPES, scope),
            mem.0,
            index.0,
            expected.0,
            value.0
        ),
        Op::AtomicLoad {
            order,
            scope,
            mem,
            index,
        } => format!(
            "atomic_load {} {} @{} [%{}]",
            name(names::ORDERS, order),
            name(names::SCOPES, scope),
            mem.0,
            index.0
        ),
        Op::SgReduce(r, a) => format!("subgroup {} %{}", name(names::SG_REDUCES, r), a.0),
        Op::SgBallot(a) => format!("subgroup ballot %{}", a.0),
        Op::SgLane(l, a, lane) => {
            format!("subgroup {} %{} %{}", name(names::SG_LANES, l), a.0, lane.0)
        }
        Op::FragLoad {
            ty,
            mem,
            index,
            stride,
        } => {
            format!(
                "frag_load {} @{} [%{}] stride %{}",
                frag(ty),
                mem.0,
                index.0,
                stride.0
            )
        }
        Op::FragFill { ty, value } => format!("frag_fill {} %{}", frag(ty), value.0),
        Op::Mma { a, b, c } => format!("mma %{} %{} %{}", a.0, b.0, c.0),
    }
}
