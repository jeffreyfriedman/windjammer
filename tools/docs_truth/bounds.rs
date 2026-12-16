//! Claim regions: an aggregate count in committed prose is a bound, not a snapshot.
//!
//! `<!-- wj:claim key=conformance.programs op=>= value=150 -->more than 150<!-- /wj:claim -->`
//!
//! The check passes when the measured value satisfies `op value`, and the text between the markers states the bound.
//! Good-direction counts use floors (`>=`), counts of unsupported or failing things use ceilings (`<=`). Raising a
//! floor is optional and never required, so an unrelated PR that adds a test or a program cannot make prose stale.
//! The exact numbers are derived on demand (`wj-docs gen --out`). Single-line spans only.

use super::config::Config;
use super::{gen_meta, md, util, Ctx, Finding};
use std::collections::BTreeMap;

pub const BEGIN: &str = "<!-- wj:claim ";
pub const END: &str = "<!-- /wj:claim -->";

#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub line: usize,
    pub key: String,
    pub op: String,
    pub value: f64,
    pub text: String,
}

/// Spans on one prose line: `Ok(claim)` or `Err(message)` for a malformed span. Spans inside inline code are skipped.
pub fn spans(line_no: usize, line: &str) -> Vec<Result<Claim, String>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line[from..].find(BEGIN) {
        let start = from + i;
        let in_code = line[..start].matches('`').count() % 2 == 1;
        let Some(close) = line[start..].find("-->").map(|c| start + c) else {
            out.push(Err("unterminated wj:claim marker".to_string()));
            break;
        };
        let after = close + 3;
        let Some(end) = line[after..].find(END).map(|e| after + e) else {
            if !in_code {
                out.push(Err("wj:claim has no closing <!-- /wj:claim --> on the same line".to_string()));
            }
            from = after;
            continue;
        };
        if !in_code {
            out.push(parse(line_no, &line[start + BEGIN.len()..close], &line[after..end]));
        }
        from = end + END.len();
    }
    out
}

fn parse(line: usize, attrs: &str, text: &str) -> Result<Claim, String> {
    let mut args = BTreeMap::new();
    for part in attrs.split_whitespace() {
        let (k, v) = part.split_once('=').ok_or_else(|| format!("malformed wj:claim attribute `{part}`"))?;
        args.insert(k, v);
    }
    let get = |k: &str| args.get(k).copied().ok_or_else(|| format!("wj:claim needs {k}="));
    let op = get("op")?;
    if op != ">=" && op != "<=" {
        return Err(format!("wj:claim op must be `>=` or `<=`, not `{op}`"));
    }
    let value = get("value")?.parse::<f64>().map_err(|_| "wj:claim value= must be a number".to_string())?;
    Ok(Claim { line, key: get("key")?.to_string(), op: op.to_string(), value, text: text.to_string() })
}

/// `line` with every claim span removed (so the hand-typed-statistics lint sees the bound text as a claim, not a typed number).
pub fn strip(line: &str) -> String {
    if !line.contains(BEGIN) {
        return line.to_string();
    }
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find(BEGIN) {
        let in_code = rest[..i].matches('`').count() % 2 == 1;
        let Some(end) = rest[i..].find(END).map(|e| i + e + END.len()) else { break };
        out.push_str(&rest[..i]);
        if in_code {
            out.push_str(&rest[i..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn thousands(v: f64) -> String {
    let digits = format!("{}", v as i64);
    let mut s = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            s.push(',');
        }
        s.push(c);
    }
    s
}

/// True when `text` names the bound: its number (plain or with thousands separators), or `no`/`none`/`zero` for 0.
pub fn states_bound(text: &str, value: f64) -> bool {
    let low = text.to_lowercase();
    if low.contains(&format!("{}", value as i64)) || low.contains(&thousands(value)) {
        return true;
    }
    value == 0.0 && low.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "no" | "none" | "zero"))
}

pub fn check_claim(file: &str, c: &Claim, measured: Option<f64>) -> Vec<Finding> {
    let mut out = Vec::new();
    let Some(m) = measured else {
        out.push(Finding::fail("bounds", file, c.line, format!("claim key `{}` is not a computed or measured metric", c.key)));
        return out;
    };
    let ok = if c.op == ">=" { m >= c.value } else { m <= c.value };
    if !ok {
        out.push(Finding::fail("bounds", file, c.line, format!("claim `{}` is false: {} is {m}, which is not {} {}", c.text, c.key, c.op, c.value)));
    }
    if !states_bound(&c.text, c.value) {
        out.push(Finding::fail("bounds", file, c.line, format!("claim text `{}` must state its bound {}", c.text, thousands(c.value))));
    }
    out
}

/// All claims of one document, with parse errors as findings.
pub fn claims_in(file: &str, text: &str) -> (Vec<Claim>, Vec<Finding>) {
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for (ln, line) in md::prose_lines(text) {
        if !line.contains(BEGIN) {
            continue;
        }
        for s in spans(ln, line) {
            match s {
                Ok(c) => ok.push(c),
                Err(e) => bad.push(Finding::fail("bounds", file, ln, e)),
            }
        }
    }
    (ok, bad)
}

pub fn check_all(ctx: &Ctx, cfg: &Config) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut metrics: Option<BTreeMap<String, u64>> = None;
    for f in util::walk(&ctx.root).into_iter().filter(|f| f.ends_with(".md")) {
        if cfg.excluded("bounds", &f) {
            continue;
        }
        let text = ctx.read(&f);
        if !text.contains(BEGIN) {
            continue;
        }
        let (claims, bad) = claims_in(&f, &text);
        out.extend(bad);
        for c in &claims {
            let m = metrics.get_or_insert_with(|| gen_meta::computed(ctx));
            let measured = m.get(&c.key).map(|v| *v as f64).or_else(|| gen_meta::metric(ctx, &c.key).ok().and_then(|s| s.parse::<f64>().ok()));
            out.extend(check_claim(&f, c, measured));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_strips() {
        let l = "There are <!-- wj:claim key=a.b op=>= value=2600 -->more than 2,600<!-- /wj:claim --> programs.";
        let c = spans(3, l).remove(0).unwrap();
        assert_eq!((c.key.as_str(), c.op.as_str(), c.value, c.text.as_str()), ("a.b", ">=", 2600.0, "more than 2,600"));
        assert_eq!(strip(l), "There are  programs.");
        assert!(states_bound(&c.text, c.value));
        assert!(spans(1, "`<!-- wj:claim key=a op=>= value=1 -->x<!-- /wj:claim -->`").is_empty());
        assert!(spans(1, "<!-- wj:claim key=a op=== value=1 -->x<!-- /wj:claim -->")[0].is_err());
    }
}
