//! The parser of the text form (see `print` for the form).
//!
//! The parser accepts only canonical text: exact indentation, single spaces, no blank lines, no comments, a final
//! newline, decimal integers without leading zeros and float constants with exactly one hex digit per 4 bits of their
//! type. So for every text it accepts, printing the result gives the text back. It checks shape only; whether the
//! kernel makes sense is `validate`'s job.

use std::fmt;

use crate::ir::*;
use crate::names::{self, lookup};
use crate::print::hex_digits;
use crate::types::{Frag, Scalar};

/// The longest text the parser reads.
pub const MAX_TEXT_BYTES: usize = 4 << 20;

/// Why a text is not a kernel: the line (from 1; 0 for the text as a whole) and what was wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "kernel text line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

type P<T> = Result<T, String>;

/// Parse the text form of one kernel.
pub fn parse(text: &str) -> Result<Kernel, ParseError> {
    let whole = |m: &str| ParseError {
        line: 0,
        message: m.to_string(),
    };
    if text.len() > MAX_TEXT_BYTES {
        return Err(whole("text too long"));
    }
    let Some(body) = text.strip_suffix('\n') else {
        return Err(whole("text must end with a newline"));
    };
    if body.contains('\r') {
        return Err(whole("carriage return in text"));
    }
    let mut p = Parser {
        lines: body.split('\n').collect(),
        pos: 0,
        at: 0,
    };
    p.kernel().map_err(|message| ParseError {
        line: p.at + 1,
        message,
    })
}

struct Parser<'a> {
    lines: Vec<&'a str>,
    /// The next line to read.
    pos: usize,
    /// The line being read, which an error names.
    at: usize,
}

/// The words of one line.
struct Words<'a> {
    words: Vec<&'a str>,
    i: usize,
}

impl<'a> Words<'a> {
    fn next(&mut self) -> P<&'a str> {
        let w = self
            .words
            .get(self.i)
            .copied()
            .ok_or("line ends too early")?;
        self.i += 1;
        Ok(w)
    }

    fn peek(&self) -> Option<&'a str> {
        self.words.get(self.i).copied()
    }

    fn expect(&mut self, word: &str) -> P<()> {
        let w = self.next()?;
        if w == word {
            Ok(())
        } else {
            Err(format!("expected `{word}`, found `{w}`"))
        }
    }

    fn end(&self) -> P<()> {
        match self.peek() {
            None => Ok(()),
            Some(w) => Err(format!("unexpected `{w}`")),
        }
    }

    fn val(&mut self) -> P<Val> {
        let w = self.next()?;
        val(w)
    }

    fn u32(&mut self) -> P<u32> {
        let w = self.next()?;
        number(w)
    }

    fn mem(&mut self) -> P<MemId> {
        let w = self.next()?;
        let n = w
            .strip_prefix('@')
            .ok_or_else(|| format!("expected a memory `@n`, found `{w}`"))?;
        Ok(MemId(number(n)?))
    }

    fn index(&mut self) -> P<Val> {
        let w = self.next()?;
        let inner = w
            .strip_prefix('[')
            .and_then(|w| w.strip_suffix(']'))
            .ok_or_else(|| format!("expected an index `[%n]`, found `{w}`"))?;
        val(inner)
    }

    fn scalar(&mut self) -> P<Scalar> {
        let w = self.next()?;
        scalar(w)
    }

    fn word_of<T: Copy>(&mut self, table: &[(T, &'static str)], what: &str) -> P<T> {
        let w = self.next()?;
        lookup(table, w).ok_or_else(|| format!("expected {what}, found `{w}`"))
    }

    fn order(&mut self) -> P<Order> {
        self.word_of(names::ORDERS, "an ordering")
    }

    fn scope(&mut self) -> P<Scope> {
        self.word_of(names::SCOPES, "a scope")
    }
}

/// A decimal `u32` without leading zeros.
fn number(w: &str) -> P<u32> {
    let canonical =
        !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()) && (w == "0" || !w.starts_with('0'));
    if !canonical {
        return Err(format!("expected a number, found `{w}`"));
    }
    w.parse().map_err(|_| format!("number out of range: `{w}`"))
}

fn val(w: &str) -> P<Val> {
    let n = w
        .strip_prefix('%')
        .ok_or_else(|| format!("expected a value `%n`, found `{w}`"))?;
    Ok(Val(number(n)?))
}

fn scalar(w: &str) -> P<Scalar> {
    if let Some(s) = lookup(names::PLAIN_SCALARS, w) {
        return Ok(s);
    }
    if let Some((base, rest)) = w.split_once('<') {
        if let Some(b) = rest.strip_suffix('>') {
            if let Some((make, _)) = names::BLOCK_SCALARS.iter().find(|(_, n)| *n == base) {
                return Ok(make(number(b)?));
            }
        }
    }
    Err(format!("expected a type, found `{w}`"))
}

fn frag(w: &str) -> P<Frag> {
    let bad = || format!("expected a fragment type `frag<role,elem,RxC>`, found `{w}`");
    let inner = w
        .strip_prefix("frag<")
        .and_then(|w| w.strip_suffix('>'))
        .ok_or_else(bad)?;
    let mut parts = inner.split(',');
    let (Some(role), Some(elem), Some(shape), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let role = lookup(names::ROLES, role).ok_or_else(bad)?;
    let (rows, cols) = shape.split_once('x').ok_or_else(bad)?;
    Ok(Frag {
        role,
        elem: scalar(elem)?,
        rows: number(rows)?,
        cols: number(cols)?,
    })
}

fn profile(w: &str) -> P<Profile> {
    Ok(match w {
        "exact" => Profile::Exact,
        "int-exact" => Profile::IntExact,
        "fma_ok" => Profile::FmaOk,
        "fast" => Profile::Fast,
        _ => {
            let chunk = w
                .strip_prefix("mma_f16acc<")
                .and_then(|w| w.strip_suffix('>'))
                .ok_or_else(|| format!("expected a profile, found `{w}`"))?;
            Profile::MmaF16Acc {
                chunk: number(chunk)?,
            }
        }
    })
}

fn builtin(w: &str) -> P<Builtin> {
    match w {
        "subgroup_lane" => return Ok(Builtin::SubgroupLane),
        "subgroup_size" => return Ok(Builtin::SubgroupSize),
        _ => {}
    }
    let bad = || format!("expected a builtin, found `{w}`");
    let (base, axis) = w.split_once('.').ok_or_else(bad)?;
    let axis = lookup(names::AXES, axis).ok_or_else(bad)?;
    Ok(match base {
        "lane" => Builtin::Lane(axis),
        "group" => Builtin::Group(axis),
        "group_size" => Builtin::GroupSize(axis),
        "groups" => Builtin::Groups(axis),
        _ => return Err(bad()),
    })
}

fn lit(s: Scalar, w: &str) -> P<Lit> {
    match w {
        "true" => return Ok(Lit::Bool(true)),
        "false" => return Ok(Lit::Bool(false)),
        _ => {}
    }
    if let Some(hex) = w.strip_prefix("0x") {
        let ok = hex.len() == hex_digits(s)
            && hex.len() <= 16
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !ok {
            return Err(format!(
                "a constant of this type is `0x` and {} lowercase hex digits, found `{w}`",
                hex_digits(s)
            ));
        }
        return u64::from_str_radix(hex, 16)
            .map(Lit::Bits)
            .map_err(|_| format!("bad hex constant `{w}`"));
    }
    let (neg, digits) = match w.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, w),
    };
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && !(neg && digits == "0")
        && digits.len() <= 30;
    if !canonical {
        return Err(format!("expected a constant, found `{w}`"));
    }
    let v: i128 = digits.parse().map_err(|_| format!("bad constant `{w}`"))?;
    Ok(Lit::Int(if neg { -v } else { v }))
}

impl<'a> Parser<'a> {
    /// The words of the next line, which must be at `depth`.
    fn line(&mut self, depth: usize) -> P<Words<'a>> {
        self.at = self.pos;
        let line = *self.lines.get(self.pos).ok_or("text ends too early")?;
        let indent = "  ".repeat(depth);
        let rest = line
            .strip_prefix(indent.as_str())
            .ok_or("wrong indentation")?;
        if rest.is_empty() || rest.starts_with(' ') {
            return Err("wrong indentation or blank line".into());
        }
        let words: Vec<&str> = rest.split(' ').collect();
        if words.iter().any(|w| w.is_empty()) {
            return Err("words are separated by exactly one space".into());
        }
        self.pos += 1;
        Ok(Words { words, i: 0 })
    }

    /// The next line, at `depth`, must be exactly `text`.
    fn exact(&mut self, depth: usize, text: &str) -> P<()> {
        let mut w = self.line(depth)?;
        for word in text.split(' ') {
            w.expect(word)?;
        }
        w.end()
    }

    fn peek_word(&self, depth: usize) -> Option<&'a str> {
        let line = self.lines.get(self.pos)?;
        line.strip_prefix("  ".repeat(depth).as_str())?
            .split(' ')
            .next()
    }

    fn kernel(&mut self) -> P<Kernel> {
        self.exact(0, "kir 2")?;
        let mut w = self.line(0)?;
        w.expect("kernel")?;
        let name = w.next()?.to_string();
        w.end()?;
        let mut w = self.line(0)?;
        w.expect("profile")?;
        let profile = profile(w.next()?)?;
        w.end()?;
        let mut w = self.line(0)?;
        w.expect("group")?;
        let group = [w.u32()?, w.u32()?, w.u32()?];
        w.end()?;
        let mut subgroup = None;
        if self.peek_word(0) == Some("subgroup") {
            let mut w = self.line(0)?;
            w.expect("subgroup")?;
            subgroup = Some(w.u32()?);
            w.end()?;
        }
        let mut mems = Vec::new();
        while self.peek_word(0) == Some("mem") {
            let mut w = self.line(0)?;
            w.expect("mem")?;
            let id = w.mem()?;
            if id.0 as usize != mems.len() {
                return Err(format!(
                    "memory bindings are numbered in order; expected @{}",
                    mems.len()
                ));
            }
            let space = w.word_of(names::SPACES, "a memory space")?;
            let elem = w.scalar()?;
            let len = w.u32()?;
            let access = w.word_of(names::ACCESSES, "`read` or `read_write`")?;
            w.end()?;
            mems.push(Mem {
                space,
                elem,
                len,
                access,
            });
        }
        let mut params = Vec::new();
        while self.peek_word(0) == Some("param") {
            let mut w = self.line(0)?;
            w.expect("param")?;
            let p = w.next()?;
            if p != format!("${}", params.len()) {
                return Err(format!(
                    "parameters are numbered in order; expected ${}",
                    params.len()
                ));
            }
            params.push(w.scalar()?);
            w.end()?;
        }
        self.exact(0, "body {")?;
        let body = self.region(1)?;
        self.exact(0, "}")?;
        if self.pos != self.lines.len() {
            self.at = self.pos;
            return Err("text after the kernel".into());
        }
        Ok(Kernel {
            name,
            profile,
            group,
            subgroup,
            mems,
            params,
            body,
        })
    }

    /// Statements at `depth` up to and including the `yield`.
    fn region(&mut self, depth: usize) -> P<Region> {
        let mut stmts = Vec::new();
        loop {
            let mut w = self.line(depth)?;
            if w.peek() == Some("yield") {
                w.next()?;
                let mut yields = Vec::new();
                while w.peek().is_some() {
                    yields.push(w.val()?);
                }
                return Ok(Region { stmts, yields });
            }
            stmts.push(self.stmt(depth, w)?);
        }
    }

    fn stmt(&mut self, depth: usize, mut w: Words<'a>) -> P<Stmt> {
        let mut results = Vec::new();
        if w.words.contains(&"=") {
            while w.peek() != Some("=") {
                results.push(w.val()?);
            }
            w.expect("=")?;
            if results.is_empty() {
                return Err("`=` with nothing to define".into());
            }
        }
        let head = w.next()?;
        match head {
            "if" => {
                let cond = w.val()?;
                w.expect("{")?;
                w.end()?;
                let then_region = self.region(depth + 1)?;
                self.exact(depth, "} else {")?;
                let else_region = self.region(depth + 1)?;
                self.exact(depth, "}")?;
                return Ok(Stmt::If {
                    results,
                    cond,
                    then_region,
                    else_region,
                });
            }
            "loop" => {
                let var = w.val()?;
                w.expect("from")?;
                let lo = w.val()?;
                w.expect("to")?;
                let hi = w.val()?;
                w.expect("step")?;
                let step = w.u32()?;
                let mut carries = Vec::new();
                while w.peek() == Some("carry") {
                    w.next()?;
                    let param = w.val()?;
                    w.expect("init")?;
                    carries.push(Carry {
                        param,
                        init: w.val()?,
                    });
                }
                w.expect("{")?;
                w.end()?;
                let body = self.region(depth + 1)?;
                self.exact(depth, "}")?;
                return Ok(Stmt::Loop {
                    results,
                    var,
                    lo,
                    hi,
                    step,
                    carries,
                    body,
                });
            }
            _ => {}
        }
        if !results.is_empty() {
            if results.len() != 1 {
                return Err("an operation defines exactly one value".into());
            }
            let op = op(head, &mut w)?;
            w.end()?;
            return Ok(Stmt::Let {
                dst: results[0],
                op,
            });
        }
        let s = match head {
            "store" => Stmt::Store {
                mem: w.mem()?,
                index: w.index()?,
                value: w.val()?,
            },
            "atomic_store" => Stmt::AtomicStore {
                order: w.order()?,
                scope: w.scope()?,
                mem: w.mem()?,
                index: w.index()?,
                value: w.val()?,
            },
            "frag_store" => {
                let mem = w.mem()?;
                let index = w.index()?;
                w.expect("stride")?;
                Stmt::FragStore {
                    mem,
                    index,
                    stride: w.val()?,
                    frag: w.val()?,
                }
            }
            "barrier" => Stmt::Barrier(w.scope()?),
            "fence" => Stmt::Fence {
                order: w.order()?,
                scope: w.scope()?,
            },
            "fault" => Stmt::Fault {
                code: w.u32()?,
                cond: w.val()?,
            },
            _ => return Err(format!("unknown statement `{head}`")),
        };
        w.end()?;
        Ok(s)
    }
}

fn op(head: &str, w: &mut Words<'_>) -> P<Op> {
    if let Some(u) = lookup(names::UNOPS, head) {
        return Ok(Op::Unary(u, w.val()?));
    }
    if let Some(b) = lookup(names::BINOPS, head) {
        return Ok(Op::Binary(b, w.val()?, w.val()?));
    }
    Ok(match head {
        "const" => {
            let s = w.scalar()?;
            Op::Const(s, lit(s, w.next()?)?)
        }
        "param" => {
            let p = w.next()?;
            let n = p
                .strip_prefix('$')
                .ok_or_else(|| format!("expected a parameter `$n`, found `{p}`"))?;
            Op::Param(ParamId(number(n)?))
        }
        "builtin" => Op::Builtin(builtin(w.next()?)?),
        "cmp" => Op::Cmp(
            w.word_of(names::CMPOPS, "a comparison")?,
            w.val()?,
            w.val()?,
        ),
        "select" => Op::Select(w.val()?, w.val()?, w.val()?),
        "convert" => {
            let to = w.scalar()?;
            let mode = match w.peek() {
                Some("nearest_even") => Some(Mode::NearestEven),
                Some("toward_zero") => Some(Mode::TowardZero),
                Some("wrap") => Some(Mode::Wrap),
                Some("stochastic") => {
                    w.next()?;
                    Some(Mode::Stochastic(w.val()?))
                }
                _ => None,
            };
            if matches!(
                mode,
                Some(Mode::NearestEven | Mode::TowardZero | Mode::Wrap)
            ) {
                w.next()?;
            }
            Op::Convert {
                to,
                mode,
                src: w.val()?,
            }
        }
        "load" => Op::Load {
            mem: w.mem()?,
            index: w.index()?,
        },
        "atomic" => Op::Atomic {
            op: w.word_of(names::ATOMICS, "an atomic operation")?,
            order: w.order()?,
            scope: w.scope()?,
            mem: w.mem()?,
            index: w.index()?,
            value: w.val()?,
        },
        "atomic_cas" => Op::AtomicCas {
            order: w.order()?,
            scope: w.scope()?,
            mem: w.mem()?,
            index: w.index()?,
            expected: w.val()?,
            value: w.val()?,
        },
        "atomic_load" => Op::AtomicLoad {
            order: w.order()?,
            scope: w.scope()?,
            mem: w.mem()?,
            index: w.index()?,
        },
        "subgroup" => {
            let kind = w.next()?;
            if kind == "ballot" {
                Op::SgBallot(w.val()?)
            } else if let Some(r) = lookup(names::SG_REDUCES, kind) {
                Op::SgReduce(r, w.val()?)
            } else if let Some(l) = lookup(names::SG_LANES, kind) {
                Op::SgLane(l, w.val()?, w.val()?)
            } else {
                return Err(format!("unknown subgroup operation `{kind}`"));
            }
        }
        "frag_load" => {
            let ty = frag(w.next()?)?;
            let mem = w.mem()?;
            let index = w.index()?;
            w.expect("stride")?;
            Op::FragLoad {
                ty,
                mem,
                index,
                stride: w.val()?,
            }
        }
        "frag_fill" => Op::FragFill {
            ty: frag(w.next()?)?,
            value: w.val()?,
        },
        "mma" => Op::Mma {
            a: w.val()?,
            b: w.val()?,
            c: w.val()?,
        },
        _ => return Err(format!("unknown operation `{head}`")),
    })
}
