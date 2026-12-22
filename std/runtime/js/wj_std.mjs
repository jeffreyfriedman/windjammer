// Windjammer std shims for JavaScript: the portable subset of std::{math, strings, fs, time}.
// Signatures mirror std/<module>.wj (see src/codegen/portable/stdlib.rs). usize/i64/u64 are BigInt.

import { $panic, $strSlice, $strlen, $split, $lines, $CapFault } from "./wj_core.mjs";

const nodeFs = typeof process !== "undefined" && process.versions && process.versions.node ? await import("node:fs") : null;
const nodePath = nodeFs ? await import("node:path") : null;

// ---- math ---------------------------------------------------------------------------------
export const $std_math_sqrt = Math.sqrt;
export const $std_math_cbrt = Math.cbrt;
export const $std_math_round = (x) => (x < 0 ? -Math.round(-x) : Math.round(x));
export const $std_math_floor = Math.floor;
export const $std_math_ceil = Math.ceil;
export const $std_math_trunc = Math.trunc;
export const $std_math_sin = Math.sin;
export const $std_math_cos = Math.cos;
export const $std_math_tan = Math.tan;
export const $std_math_asin = Math.asin;
export const $std_math_acos = Math.acos;
export const $std_math_atan = Math.atan;
export const $std_math_exp = Math.exp;
export const $std_math_ln = Math.log;
export const $std_math_log2 = Math.log2;
export const $std_math_log10 = Math.log10;
export const $std_math_abs_f64 = Math.abs;
export const $std_math_signum = (x) => (Number.isNaN(x) ? NaN : x < 0 || Object.is(x, -0) ? -1 : 1);
export const $std_math_to_radians = (x) => (x * Math.PI) / 180;
export const $std_math_to_degrees = (x) => (x * 180) / Math.PI;
export const $std_math_pow = Math.pow;
export const $std_math_atan2 = Math.atan2;
export const $std_math_hypot = Math.hypot;
export const $std_math_min_f64 = (a, b) => (Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.min(a, b));
export const $std_math_max_f64 = (a, b) => (Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.max(a, b));
export const $std_math_clamp_f64 = (x, lo, hi) => $std_math_min_f64($std_math_max_f64(x, lo), hi);
export const $std_math_abs_i64 = (x) => (x < 0n ? -x : x);
export const $std_math_min_i64 = (a, b) => (a < b ? a : b);
export const $std_math_max_i64 = (a, b) => (a > b ? a : b);
export const $std_math_clamp_i64 = (x, lo, hi) => (x < lo ? lo : x > hi ? hi : x);
export const $std_math_is_nan = Number.isNaN;
export const $std_math_is_infinite = (x) => Math.abs(x) === Infinity;
export const $std_math_is_finite = Number.isFinite;

// ---- strings ------------------------------------------------------------------------------
export const $std_strings_to_upper = (s) => s.toUpperCase();
export const $std_strings_to_lower = (s) => s.toLowerCase();
export const $std_strings_trim = (s) => s.trim();
export const $std_strings_trim_start = (s) => s.trimStart();
export const $std_strings_trim_end = (s) => s.trimEnd();
export const $std_strings_split = (s, d) => $split(s, d);
export const $std_strings_split_lines = (s) => $lines(s);
export const $std_strings_split_whitespace = (s) => s.split(/\s+/).filter((x) => x.length > 0);
export const $std_strings_join = (parts, d) => parts.join(d);
export const $std_strings_chars = (s) => Array.from(s);
export const $std_strings_from_chars = (cs) => cs.join("");
export const $std_strings_substring_chars = (s, a, b) => Array.from(s).slice(Number(a), Number(b)).join("");
export const $std_strings_substring = (s, a, b) => $strSlice(s, a, b, false);
export const $std_strings_is_empty = (s) => s.length === 0;
export const $std_strings_starts_with = (s, p) => s.startsWith(p);
export const $std_strings_ends_with = (s, p) => s.endsWith(p);
export const $std_strings_contains = (s, p) => s.includes(p);
export const $std_strings_replace = (s, a, b) => s.split(a).join(b);
export const $std_strings_len = (s) => BigInt($strlen(s));
export const $std_strings_char_count = (s) => BigInt(Array.from(s).length);
export const $std_strings_repeat = (s, n) => s.repeat(Number(n));
export const $std_strings_byte_at = (s, i) => {
  const b = new TextEncoder().encode(s);
  const n = Number(i);
  return n < b.length ? b[n] : $panic("index out of bounds");
};

// ---- capabilities (ADR-0021) ---------------------------------------------------------------
// The program's grant, installed by generated code only when some std call cannot be proven inside it at compile
// time. Same rules as windjammer-runtime's caps_core (the conformance vectors in tests/effects/vectors.json pin both).
// Portable programs reach the file system only, so only fs.read / fs.write are matched here.
let capsGrant = null;
// ASCII letters only, like caps_core::fold_case: the Kelvin sign U+212A is not "k".
const capsFold = (s) => (typeof process !== "undefined" && (process.platform === "darwin" || process.platform === "win32") ? s.replace(/[A-Z]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 32)) : s);
const capsComps = (p) => p.split(/[\\/]/).filter((c) => c !== "").map(capsFold);

function capsCanonical(p, base) {
  const lex = nodePath.resolve(base, p);
  let existing = lex;
  const rest = [];
  for (;;) {
    try {
      let c = nodeFs.realpathSync.native(existing);
      for (let i = rest.length - 1; i >= 0; i--) c = nodePath.join(c, rest[i]);
      return c;
    } catch {
      const parent = nodePath.dirname(existing);
      if (parent === existing) return lex;
      rest.push(nodePath.basename(existing));
      existing = parent;
    }
  }
}

const capsGlob = (pat, s) => new RegExp("^" + pat.split("*").map((x) => x.replace(/[.+?^${}()|[\]\\]/g, "\\$&")).join(".*") + "$").test(s);

function capsTail(tail, rest) {
  if (tail.length === 0) return rest.length === 0;
  if (tail[0] === "**") {
    for (let j = 0; j <= rest.length; j++) if (capsTail(tail.slice(1), rest.slice(j))) return true;
    return false;
  }
  return rest.length > 0 && capsGlob(capsFold(tail[0]), rest[0]) && capsTail(tail.slice(1), rest.slice(1));
}

function capsPathMatches(pat, target, root) {
  const segs = pat.split("/").filter((s) => s !== "" && s !== ".");
  let firstGlob = segs.findIndex((s) => s.includes("*"));
  if (firstGlob < 0) firstGlob = segs.length;
  const prefixStr = (pat.startsWith("/") ? "/" : "") + segs.slice(0, firstGlob).join("/");
  const pc = capsComps(capsCanonical(prefixStr === "" ? "." : prefixStr, root));
  const t = capsComps(target);
  if (t.length < pc.length || pc.some((c, i) => t[i] !== c)) return false;
  const tail = segs.slice(firstGlob);
  const rest = t.slice(pc.length);
  return tail.length === 0 ? rest.length === 0 : capsTail(tail, rest);
}

// caps_core/protected_fold.txt: the characters that stand for a letter of a protected file name.
// tests/effects_vectors_test.rs fails when the two differ.
const capsProtectedFold = new Map([
  [0x0041, "a"],
  [0x0042, "b"],
  [0x0043, "c"],
  [0x0045, "e"],
  [0x0049, "i"],
  [0x004A, "j"],
  [0x004B, "k"],
  [0x004C, "l"],
  [0x004D, "m"],
  [0x004F, "o"],
  [0x0050, "p"],
  [0x0053, "s"],
  [0x0054, "t"],
  [0x0057, "w"],
  [0x0130, "i"],
  [0x0131, "i"],
  [0x017F, "s"],
  [0x212A, "k"],
]);

// Every case-equivalent spelling is one name, on every OS, like caps_core::grant::protected_name: Unicode included,
// because APFS folds the Kelvin sign U+212A to "k" and the long s U+017F to "s". Unlike in capsFold, a wider fold can
// only deny more here.
const capsProtected = (p) => {
  const name = Array.from(nodePath.basename(p), (c) => capsProtectedFold.get(c.codePointAt(0)) ?? c).join("");
  return name === "wj.toml" || name.endsWith(".wj-capabilities.lock") || name.endsWith(".wj");
};

const CAPS_DEFAULT_GRANTED = new Set(["time", "random", "console"]);

function capsDisplay(grant, res) {
  const abs = nodePath.resolve(process.cwd(), res);
  const rel = nodePath.relative(grant.root, abs);
  if (rel === "") return ".";
  return rel.startsWith("..") || nodePath.isAbsolute(rel) ? abs : "./" + rel;
}

/** Decide one use against `grant`: null = allowed, otherwise the denial text. */
function capsDecide(grant, kind, resource) {
  // standard devices are the console / the entropy source, not files
  if ((kind === "fs.read" || kind === "fs.write") && resource !== undefined) {
    const reading = kind === "fs.read";
    if (resource === "/dev/null") return null;
    if ((resource === "/dev/stdin" && reading) || ((resource === "/dev/stdout" || resource === "/dev/stderr") && !reading)) return capsDecide(grant, "console", undefined);
    if ((resource === "/dev/urandom" || resource === "/dev/random") && reading) return capsDecide(grant, "random", undefined);
  }
  const deny = (outside, scopeText) => {
    const shown = resource === undefined ? undefined : capsDisplay(grant, resource);
    const subject = shown === undefined ? kind : `${kind}(${shown})`;
    const entry = shown === undefined ? `${kind} = true` : `${kind} = ["${shown}"]`;
    return `error: capability denied: ${subject}\n  = grant in force: ${scopeText}\n  = to allow: add \`${entry}\` under [capabilities] in wj.toml\n`;
  };
  if (grant.deny.includes(kind)) return deny(false, `${kind} is denied`);
  const scope = grant.allow[kind];
  if (scope === undefined) return CAPS_DEFAULT_GRANTED.has(kind) ? null : deny(false, `${kind} not granted`);
  if (scope.length === 1 && scope[0] === "*") return null;
  if (resource === undefined) return deny(true, `${kind} = [${scope.join(", ")}]`);
  const target = capsCanonical(resource, process.cwd());
  const inside = (pat) => capsPathMatches(pat, target, grant.root);
  const ok = kind === "fs.write" && capsProtected(target) ? scope.some((pat) => !pat.includes("*") && inside(pat)) : scope.some(inside);
  return ok ? null : deny(true, `${kind} = [${scope.join(", ")}]`);
}

/** Install the grant (generated code calls this once, before `main`). */
export function $caps_install(spec) {
  capsGrant = { root: nodePath.resolve(spec.root), allow: spec.allow, deny: spec.deny };
}

/** Conformance vectors: `"allow"` or `"deny"` for one use under `spec` (not the installed grant). */
export function $caps_vector(spec, kind, resource) {
  return capsDecide({ root: nodePath.resolve(spec.root), allow: spec.allow, deny: spec.deny }, kind, resource) === null ? "allow" : "deny";
}

function capsFs(kind, p) {
  if (!capsGrant) return;
  const d = capsDecide(capsGrant, kind, p);
  if (d !== null) throw new $CapFault(d);
}

// ---- fs -----------------------------------------------------------------------------------
const needFs = () => (nodeFs ? nodeFs : $panic("std::fs is not available in this JavaScript environment"));
const attempt = (f) => {
  try {
    return { ok: true, v: f() };
  } catch (e) {
    return { ok: false, v: String((e && e.message) || e) };
  }
};
export const $std_fs_read_to_string = (p) => { capsFs("fs.read", p); return attempt(() => needFs().readFileSync(p, "utf8")); };
export const $std_fs_write = (p, c) => { capsFs("fs.write", p); return attempt(() => void needFs().writeFileSync(p, c)); };
export const $std_fs_append = (p, c) => { capsFs("fs.write", p); return attempt(() => void needFs().appendFileSync(p, c)); };
export const $std_fs_remove_file = (p) => { capsFs("fs.write", p); return attempt(() => void needFs().unlinkSync(p)); };
export const $std_fs_create_dir_all = (p) => { capsFs("fs.write", p); return attempt(() => void needFs().mkdirSync(p, { recursive: true })); };
export const $std_fs_remove_dir_all = (p) => { capsFs("fs.write", p); return attempt(() => void needFs().rmSync(p, { recursive: true, force: true })); };
export const $std_fs_exists = (p) => { capsFs("fs.read", p); return needFs().existsSync(p); };
export const $std_fs_is_file = (p) => { capsFs("fs.read", p); try { return needFs().statSync(p).isFile(); } catch { return false; } };
export const $std_fs_is_dir = (p) => { capsFs("fs.read", p); try { return needFs().statSync(p).isDirectory(); } catch { return false; } };

// ---- time ---------------------------------------------------------------------------------
export const $std_time_now_millis = () => BigInt(Date.now());
export const $std_time_now_unix = () => BigInt(Math.floor(Date.now() / 1000));
export const $std_time_sleep_millis = (ms) => {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, Number(ms));
};
