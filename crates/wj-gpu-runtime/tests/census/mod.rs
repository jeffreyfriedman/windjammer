//! OF0 feature census (design/wj-gpu-optional-features.md §12 slice 1): what one wgpu adapter really
//! offers, as one JSON document per adapter. Test-only: shared by `examples/gpu_census.rs` (the printer the Colab and
//! device jobs run) and `tests/gpu_census.rs` (its checks). Nothing here is on the `wj_gpu` surface.
//!
//! Per adapter it records the adapter info, every wgpu feature flag and every limit the adapter reports, the subgroup
//! sizes, the downlevel capabilities, the cooperative matrix shape list with a compile-and-run probe per listed shape,
//! and the open time of a device that requests every non-experimental feature against one that requests none.
//!
//! No silent fallback: every adapter the instance enumerates is reported as itself (hardware or software alike); the
//! job gate decides which device type it accepts. Only when enumeration returns nothing (some sandboxes hide the
//! list) is the default adapter requested, and the document then says `"adapter_source": "request_adapter"`.
//!
//! The experimental opt-in (`ExperimentalFeatures::enabled()`, needed for `EXPERIMENTAL_COOPERATIVE_MATRIX`) lives
//! only here, on a probe device of its own; `wj_gpu`'s open path never sets it.
#![allow(dead_code)] // each including target uses a different subset

use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

/// Bumped when a key changes meaning; consumers check it.
pub const SCHEMA: &str = "wj-gpu-census/1";
/// The wgpu version `crates/wj-gpu-runtime/Cargo.toml` pins (`=29.0.4`).
pub const WGPU_VERSION: &str = "29.0.4";

// ---------------------------------------------------------------------------------------------------------------
// A small JSON value: the crate has no JSON dependency and the census must not add one.

#[derive(Clone, Debug, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    /// Already-formatted number (integers exactly; floats with `{:?}` so they round-trip).
    Num(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

pub fn s(v: impl Into<String>) -> J {
    J::Str(v.into())
}
pub fn n(v: impl std::fmt::Display) -> J {
    J::Num(v.to_string())
}
pub fn f(v: f64) -> J {
    if v.is_finite() {
        J::Num(format!("{:?}", v))
    } else {
        J::Str(format!("{}", v)) // JSON has no NaN or infinity
    }
}
pub fn obj(fields: Vec<(&str, J)>) -> J {
    J::Obj(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn esc(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

impl J {
    /// Compact (one line) when `indent` is `None`, otherwise pretty with that many spaces per level.
    pub fn render(&self, indent: Option<usize>) -> String {
        let mut out = String::new();
        self.write(&mut out, indent, 0);
        out
    }

    fn write(&self, out: &mut String, indent: Option<usize>, depth: usize) {
        let nl = |out: &mut String, d: usize| {
            if let Some(w) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(w * d));
            }
        };
        match self {
            J::Null => out.push_str("null"),
            J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            J::Num(v) => out.push_str(v),
            J::Str(v) => esc(out, v),
            J::Arr(items) => {
                // Arrays of scalars stay on one line even when pretty: feature lists read better that way.
                let flat = items.iter().all(|i| !matches!(i, J::Arr(_) | J::Obj(_)));
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                        if flat && indent.is_some() {
                            out.push(' ');
                        }
                    }
                    if !flat {
                        nl(out, depth + 1);
                    }
                    item.write(out, indent, depth + 1);
                }
                if !flat && !items.is_empty() {
                    nl(out, depth);
                }
                out.push(']');
            }
            J::Obj(fields) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    nl(out, depth + 1);
                    esc(out, k);
                    out.push(':');
                    if indent.is_some() {
                        out.push(' ');
                    }
                    v.write(out, indent, depth + 1);
                }
                if !fields.is_empty() {
                    nl(out, depth);
                }
                out.push('}');
            }
        }
    }
}

/// A strict reader for the documents `J::render` writes (and any standard JSON): the anti-hard-coding check reads
/// the feature list back from the printed text, not from the value that produced it.
pub fn parse(text: &str) -> Result<J, String> {
    let b = text.as_bytes();
    let mut i = 0;
    let v = parse_value(b, &mut i)?;
    skip_ws(b, &mut i);
    if i != b.len() {
        return Err(format!("trailing text at byte {}", i));
    }
    Ok(v)
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\n' | b'\r' | b'\t') {
        *i += 1;
    }
}

fn parse_value(b: &[u8], i: &mut usize) -> Result<J, String> {
    skip_ws(b, i);
    let Some(&c) = b.get(*i) else {
        return Err("unexpected end of document".into());
    };
    match c {
        b'{' => {
            *i += 1;
            let mut fields = Vec::new();
            skip_ws(b, i);
            if b.get(*i) == Some(&b'}') {
                *i += 1;
                return Ok(J::Obj(fields));
            }
            loop {
                skip_ws(b, i);
                let J::Str(k) = parse_value(b, i)? else {
                    return Err(format!("object key is not a string at byte {}", i));
                };
                skip_ws(b, i);
                if b.get(*i) != Some(&b':') {
                    return Err(format!("expected ':' at byte {}", i));
                }
                *i += 1;
                fields.push((k, parse_value(b, i)?));
                skip_ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b'}') => {
                        *i += 1;
                        return Ok(J::Obj(fields));
                    }
                    _ => return Err(format!("expected ',' or '}}' at byte {}", i)),
                }
            }
        }
        b'[' => {
            *i += 1;
            let mut items = Vec::new();
            skip_ws(b, i);
            if b.get(*i) == Some(&b']') {
                *i += 1;
                return Ok(J::Arr(items));
            }
            loop {
                items.push(parse_value(b, i)?);
                skip_ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b']') => {
                        *i += 1;
                        return Ok(J::Arr(items));
                    }
                    _ => return Err(format!("expected ',' or ']' at byte {}", i)),
                }
            }
        }
        b'"' => {
            *i += 1;
            let mut out = String::new();
            loop {
                let Some(&c) = b.get(*i) else {
                    return Err("unterminated string".into());
                };
                *i += 1;
                match c {
                    b'"' => return Ok(J::Str(out)),
                    b'\\' => {
                        let e = *b.get(*i).ok_or("unterminated escape")?;
                        *i += 1;
                        match e {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'u' => {
                                let hex = std::str::from_utf8(b.get(*i..*i + 4).ok_or("short \\u escape")?)
                                    .map_err(|e| e.to_string())?;
                                let cp = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                                out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                                *i += 4;
                            }
                            other => return Err(format!("bad escape \\{}", other as char)),
                        }
                    }
                    _ => {
                        // Copy the whole UTF-8 sequence starting at this byte.
                        let start = *i - 1;
                        let len = match c {
                            0x00..=0x7f => 1,
                            0xc0..=0xdf => 2,
                            0xe0..=0xef => 3,
                            _ => 4,
                        };
                        let chunk = b.get(start..start + len).ok_or("truncated UTF-8")?;
                        out.push_str(std::str::from_utf8(chunk).map_err(|e| e.to_string())?);
                        *i = start + len;
                    }
                }
            }
        }
        b't' if b[*i..].starts_with(b"true") => {
            *i += 4;
            Ok(J::Bool(true))
        }
        b'f' if b[*i..].starts_with(b"false") => {
            *i += 5;
            Ok(J::Bool(false))
        }
        b'n' if b[*i..].starts_with(b"null") => {
            *i += 4;
            Ok(J::Null)
        }
        b'-' | b'0'..=b'9' => {
            let start = *i;
            while *i < b.len() && matches!(b[*i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                *i += 1;
            }
            Ok(J::Num(String::from_utf8_lossy(&b[start..*i]).into_owned()))
        }
        other => Err(format!("unexpected '{}' at byte {}", other as char, i)),
    }
}

impl J {
    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Features: the printed list, and reading it back.

/// The feature set this census prints for an adapter. The anti-hard-coding check (`tests/gpu_census.rs`) and the
/// mutant `census-hardcoded` (`scripts/verify-wj-gpu-mutations.sh`) both hinge on this reading the adapter itself.
fn reported_features(adapter: &wgpu::Adapter) -> wgpu::Features {
    adapter.features()
}

/// Every set flag by its wgpu name (`SCREAMING_SNAKE_CASE`, as `Features::from_name` reads it), in flag order.
pub fn feature_names(features: wgpu::Features) -> Vec<String> {
    features.iter_names().map(|(name, _)| name.to_string()).collect()
}

/// The same flags by their spec / kebab-case names (`shader-f16`, `wgpu-cooperative-matrix`, ...).
pub fn feature_spec_names(features: wgpu::Features) -> Vec<String> {
    features
        .iter()
        .map(|one| one.as_str().unwrap_or("?").to_string())
        .collect()
}

/// Read the `"features"` list back out of a printed census document and fold it into a `Features` value. An
/// unknown name is an error, so a typo or a made-up flag cannot pass for a real one.
pub fn printed_features(doc: &str) -> Result<wgpu::Features, String> {
    let v = parse(doc)?;
    let Some(J::Arr(items)) = v.get("features") else {
        return Err("the document has no \"features\" list".into());
    };
    let mut out = wgpu::Features::empty();
    for item in items {
        let J::Str(name) = item else {
            return Err(format!("feature entry is not a string: {:?}", item));
        };
        let one = wgpu::Features::from_name(name).ok_or_else(|| format!("unknown wgpu feature name {}", name))?;
        out |= one;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Limits, downlevel, adapter info.

/// `Limits` as `{name: value}`, read from its `Debug` text so a field wgpu adds later is printed too.
pub fn limits_json(limits: &wgpu::Limits) -> J {
    let text = format!("{:?}", limits);
    let inner = text
        .find('{')
        .and_then(|a| text.rfind('}').map(|b| &text[a + 1..b]))
        .unwrap_or("");
    let mut fields = Vec::new();
    for part in inner.split(',') {
        let mut kv = part.splitn(2, ':');
        let (Some(k), Some(v)) = (kv.next(), kv.next()) else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() {
            continue;
        }
        let value = if v.parse::<u64>().is_ok() || v.parse::<i64>().is_ok() { n(v) } else { s(v) };
        fields.push((k.to_string(), value));
    }
    J::Obj(fields)
}

fn downlevel_json(d: &wgpu::DownlevelCapabilities) -> J {
    obj(vec![
        ("flags", J::Arr(d.flags.iter_names().map(|(name, _)| s(name)).collect())),
        ("shader_model", s(format!("{:?}", d.shader_model))),
        ("limits", s(format!("{:?}", d.limits))),
        ("is_webgpu_compliant", J::Bool(d.is_webgpu_compliant())),
    ])
}

fn backend_name(b: wgpu::Backend) -> String {
    format!("{:?}", b).to_lowercase()
}

fn device_type_name(t: wgpu::DeviceType) -> String {
    match t {
        wgpu::DeviceType::Other => "other",
        wgpu::DeviceType::IntegratedGpu => "integrated-gpu",
        wgpu::DeviceType::DiscreteGpu => "discrete-gpu",
        wgpu::DeviceType::VirtualGpu => "virtual-gpu",
        wgpu::DeviceType::Cpu => "cpu",
    }
    .to_string()
}

/// The one-line marker the Colab job gate greps, at line start.
pub fn adapter_line(info: &wgpu::AdapterInfo) -> String {
    format!(
        "GPU-CENSUS-ADAPTER: {} | {} | {}",
        info.name,
        backend_name(info.backend),
        device_type_name(info.device_type)
    )
}

fn info_json(info: &wgpu::AdapterInfo) -> J {
    obj(vec![
        ("name", s(&info.name)),
        ("vendor", n(info.vendor)),
        ("vendor_hex", s(format!("0x{:04x}", info.vendor))),
        ("device", n(info.device)),
        ("device_hex", s(format!("0x{:04x}", info.device))),
        ("device_type", s(device_type_name(info.device_type))),
        ("backend", s(backend_name(info.backend))),
        ("driver", s(&info.driver)),
        ("driver_info", s(&info.driver_info)),
        ("device_pci_bus_id", s(&info.device_pci_bus_id)),
    ])
}

// ---------------------------------------------------------------------------------------------------------------
// Adapters.

pub struct Found {
    pub adapter: wgpu::Adapter,
    /// "enumerate_adapters", or "request_adapter" when enumeration returned nothing.
    pub source: &'static str,
}

/// Every adapter the instance offers (`WGPU_BACKEND` narrows the backends, as in `wj_gpu`'s own open path).
pub fn adapters(instance: &wgpu::Instance) -> Vec<Found> {
    let listed = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    if !listed.is_empty() {
        return listed
            .into_iter()
            .map(|adapter| Found { adapter, source: "enumerate_adapters" })
            .collect();
    }
    let opts = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    };
    match pollster::block_on(instance.request_adapter(&opts)) {
        Ok(adapter) => vec![Found { adapter, source: "request_adapter" }],
        Err(_) => Vec::new(),
    }
}

pub fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
}

// ---------------------------------------------------------------------------------------------------------------
// The census.

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Open the experimental probe device and compile and run one kernel per listed cooperative matrix shape.
    pub probe_cooperative_matrix: bool,
    /// Time device open with every non-experimental feature against none; 0 skips it.
    pub open_repeats: usize,
}

impl Options {
    pub const FULL: Options = Options { probe_cooperative_matrix: true, open_repeats: 5 };
    /// Only what the adapter reports: no device is opened.
    pub const REPORT_ONLY: Options = Options { probe_cooperative_matrix: false, open_repeats: 0 };
}

pub fn census(found: &Found, index: usize, opts: Options) -> J {
    let started = Instant::now();
    let a = &found.adapter;
    let info = a.get_info();
    let features = reported_features(a);
    let limits = a.limits();
    let downlevel = a.get_downlevel_capabilities();
    let shapes = a.cooperative_matrix_properties();

    let has = |flag: wgpu::Features| J::Bool(features.contains(flag));
    let highlights = obj(vec![
        ("shader_f16", has(wgpu::Features::SHADER_F16)),
        ("shader_f64", has(wgpu::Features::SHADER_F64)),
        ("shader_int64", has(wgpu::Features::SHADER_INT64)),
        ("subgroup", has(wgpu::Features::SUBGROUP)),
        ("subgroup_barrier", has(wgpu::Features::SUBGROUP_BARRIER)),
        ("subgroup_vertex", has(wgpu::Features::SUBGROUP_VERTEX)),
        ("experimental_cooperative_matrix", has(wgpu::Features::EXPERIMENTAL_COOPERATIVE_MATRIX)),
        ("timestamp_query", has(wgpu::Features::TIMESTAMP_QUERY)),
        ("indirect_first_instance", has(wgpu::Features::INDIRECT_FIRST_INSTANCE)),
        ("multi_draw_indirect_count", has(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)),
        ("indirect_execution", J::Bool(downlevel.flags.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION))),
    ]);

    let open_time = if opts.open_repeats > 0 {
        guarded(|| open_time_json(a, features, &limits, opts.open_repeats))
    } else {
        s("skipped")
    };
    let coop = guarded(|| cooperative_json(a, &info, features, &limits, &shapes, opts.probe_cooperative_matrix));

    obj(vec![
        ("schema", s(SCHEMA)),
        ("wgpu_version", s(WGPU_VERSION)),
        ("adapter_index", n(index)),
        ("adapter_source", s(found.source)),
        ("adapter", info_json(&info)),
        ("subgroup", obj(vec![("min_size", n(info.subgroup_min_size)), ("max_size", n(info.subgroup_max_size))])),
        ("highlights", highlights),
        ("features", J::Arr(feature_names(features).into_iter().map(s).collect())),
        ("feature_spec_names", J::Arr(feature_spec_names(features).into_iter().map(s).collect())),
        ("limits", limits_json(&limits)),
        ("downlevel", downlevel_json(&downlevel)),
        ("cooperative_matrix", coop),
        ("open_time", open_time),
        ("census_ms", f(started.elapsed().as_secs_f64() * 1e3)),
    ])
}

/// A panic inside a driver or a naga backend becomes a recorded error, not a lost document.
fn guarded(work: impl FnOnce() -> J) -> J {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(v) => v,
        Err(p) => obj(vec![("panic", s(panic_text(&p)))]),
    }
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "non-string panic".into())
}

fn open_device(
    a: &wgpu::Adapter,
    features: wgpu::Features,
    limits: &wgpu::Limits,
    experimental: bool,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let desc = wgpu::DeviceDescriptor {
        label: Some("wj_gpu census"),
        required_features: features,
        required_limits: limits.clone(),
        experimental_features: if experimental {
            // SAFETY: test-only census device. Only the minimal probe kernels below run on it, each inside error
            // scopes; the experimental features are never enabled on `wj_gpu`'s own devices.
            unsafe { wgpu::ExperimentalFeatures::enabled() }
        } else {
            wgpu::ExperimentalFeatures::disabled()
        },
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(a.request_device(&desc)).map_err(|e| e.to_string())?;
    // Errors are collected by scopes; anything stray is printed, never a panic in the default handler.
    device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
        eprintln!("census: uncaptured wgpu error: {}", e)
    }));
    Ok((device, queue))
}

fn close_device(device: wgpu::Device, queue: wgpu::Queue) {
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    drop(queue);
    drop(device);
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    if v.is_empty() {
        f64::NAN
    } else {
        v[v.len() / 2]
    }
}

/// Device open wall clock: every non-experimental feature the adapter has, against none. Both use the adapter's own
/// limits (what `wj_gpu` requests), so only the feature set differs. Alternating order, `repeats` of each.
fn open_time_json(a: &wgpu::Adapter, features: wgpu::Features, limits: &wgpu::Limits, repeats: usize) -> J {
    let everything = features - wgpu::Features::all_experimental_mask();
    let mut none_ms = Vec::new();
    let mut all_ms = Vec::new();
    let mut errors: Vec<J> = Vec::new();
    for _ in 0..repeats {
        for (set, out) in [(wgpu::Features::empty(), &mut none_ms), (everything, &mut all_ms)] {
            let t = Instant::now();
            match open_device(a, set, limits, false) {
                Ok((d, q)) => {
                    out.push(t.elapsed().as_secs_f64() * 1e3);
                    close_device(d, q);
                }
                Err(e) => errors.push(obj(vec![
                    ("requested", s(if set.is_empty() { "none" } else { "everything" })),
                    ("error", s(e)),
                ])),
            }
        }
    }
    let arr = |v: &[f64]| J::Arr(v.iter().map(|x| f(*x)).collect());
    let (none_arr, all_arr) = (arr(&none_ms), arr(&all_ms));
    obj(vec![
        ("repeats", n(repeats)),
        ("limits", s("adapter.limits() for both")),
        ("everything_feature_count", n(everything.iter().count())),
        ("none_ms", none_arr),
        ("everything_ms", all_arr),
        ("none_median_ms", f(median(&mut none_ms))),
        ("everything_median_ms", f(median(&mut all_ms))),
        ("errors", J::Arr(errors)),
    ])
}

// ---------------------------------------------------------------------------------------------------------------
// Cooperative matrix: the shape list and the per-shape probe (design §5.1).

fn scalar_name(t: wgpu::CooperativeScalarType) -> &'static str {
    match t {
        wgpu::CooperativeScalarType::F32 => "f32",
        wgpu::CooperativeScalarType::F16 => "f16",
        wgpu::CooperativeScalarType::I32 => "i32",
        wgpu::CooperativeScalarType::U32 => "u32",
    }
}

fn shape_name(p: &wgpu::CooperativeMatrixProperties) -> String {
    format!(
        "{}x{}x{} {}->{}{}",
        p.m_size,
        p.n_size,
        p.k_size,
        scalar_name(p.ab_type),
        scalar_name(p.cr_type),
        if p.saturating_accumulation { " saturating" } else { "" }
    )
}

fn cooperative_json(
    a: &wgpu::Adapter,
    info: &wgpu::AdapterInfo,
    features: wgpu::Features,
    limits: &wgpu::Limits,
    shapes: &[wgpu::CooperativeMatrixProperties],
    probe: bool,
) -> J {
    let bit = features.contains(wgpu::Features::EXPERIMENTAL_COOPERATIVE_MATRIX);
    let listed = |p: &wgpu::CooperativeMatrixProperties| {
        vec![
            ("shape", s(shape_name(p))),
            ("m", n(p.m_size)),
            ("n", n(p.n_size)),
            ("k", n(p.k_size)),
            ("ab_type", s(scalar_name(p.ab_type))),
            ("cr_type", s(scalar_name(p.cr_type))),
            ("saturating_accumulation", J::Bool(p.saturating_accumulation)),
            ("listed", J::Bool(true)),
        ]
    };
    let verdict = if shapes.is_empty() { "not offered" } else { "listed" };
    let mut out = vec![
        ("feature_bit", J::Bool(bit)),
        ("verdict", s(verdict)),
        ("shape_count", n(shapes.len())),
    ];
    if shapes.is_empty() || !probe {
        let rows = shapes.iter().map(|p| {
            let mut r = listed(p);
            r.push(("probe", s(if probe { "not run" } else { "skipped" })));
            obj(r)
        });
        out.push(("shapes", J::Arr(rows.collect())));
        return obj(out);
    }
    if !bit {
        // A listed shape without the feature bit cannot be requested; say so rather than guess.
        let rows = shapes.iter().map(|p| {
            let mut r = listed(p);
            r.push(("probe", obj(vec![("compiled", J::Bool(false)), ("error", s("EXPERIMENTAL_COOPERATIVE_MATRIX is not offered, so no probe device can be opened"))])));
            obj(r)
        });
        out.push(("shapes", J::Arr(rows.collect())));
        return obj(out);
    }
    let wanted = wgpu::Features::EXPERIMENTAL_COOPERATIVE_MATRIX | (features & wgpu::Features::SHADER_F16);
    match open_device(a, wanted, limits, true) {
        Err(e) => {
            out.push(("probe_device_error", s(e)));
            let rows = shapes.iter().map(|p| {
                let mut r = listed(p);
                r.push(("probe", obj(vec![("compiled", J::Bool(false)), ("error", s("the probe device did not open"))])));
                obj(r)
            });
            out.push(("shapes", J::Arr(rows.collect())));
        }
        Ok((device, queue)) => {
            let wg = workgroup_size(info);
            out.push(("probe_workgroup_size", n(wg)));
            let mut proved = 0;
            let mut rows = Vec::new();
            for p in shapes {
                let result = guarded(|| probe_shape(&device, &queue, p, wanted, wg).json());
                if result.get("matches_reference") == Some(&J::Bool(true)) {
                    proved += 1;
                }
                let mut r = listed(p);
                r.push(("probe", result));
                rows.push(obj(r));
            }
            out.push(("shapes", J::Arr(rows)));
            out.push(("proved_count", n(proved)));
            // "listed, not lowerable": every listed shape failed its probe (design §5.3 go/no-go for OF5).
            out[1].1 = s(if proved > 0 { "listed, proved" } else { "listed, not lowerable" });
            close_device(device, queue);
        }
    }
    obj(out)
}

/// One subgroup's worth of invocations: cooperative matrices are subgroup-scope. 32 when the adapter reports no size.
fn workgroup_size(info: &wgpu::AdapterInfo) -> u32 {
    match info.subgroup_max_size {
        0 => 32,
        s => s.min(1024),
    }
}

#[derive(Default)]
pub struct Probe {
    pub expressible: bool,
    pub compiled: bool,
    pub ran: bool,
    pub error: Option<String>,
    pub max_abs_error: Option<f64>,
    /// The error against `B*A + C`: what a layout read as row-major instead of column-major would produce.
    pub max_abs_error_if_row_major: Option<f64>,
    pub tolerance: f64,
    pub matches_reference: bool,
    pub wgsl: String,
}

impl Probe {
    fn json(&self) -> J {
        let opt = |v: Option<f64>| v.map(f).unwrap_or(J::Null);
        obj(vec![
            ("expressible_in_wgsl", J::Bool(self.expressible)),
            ("compiled", J::Bool(self.compiled)),
            ("ran", J::Bool(self.ran)),
            ("error", self.error.clone().map(s).unwrap_or(J::Null)),
            ("max_abs_error", opt(self.max_abs_error)),
            ("max_abs_error_if_row_major", opt(self.max_abs_error_if_row_major)),
            ("tolerance", f(self.tolerance)),
            ("matches_reference", J::Bool(self.matches_reference)),
        ])
    }
}

/// The probe kernel for a square shape (naga 29 has only `coop_mat8x8` and `coop_mat16x16`): load A, B and C
/// column-major with stride `size`, `C = A * B + C`, store C.
pub fn probe_wgsl(size: u32, ab: &str, cr: &str, workgroup: u32) -> String {
    let f16 = if ab == "f16" || cr == "f16" { "enable f16;\n" } else { "" };
    format!(
        "{f16}enable wgpu_cooperative_matrix;\n\
         @group(0) @binding(0) var<storage, read> a: array<{ab}>;\n\
         @group(0) @binding(1) var<storage, read> b: array<{ab}>;\n\
         @group(0) @binding(2) var<storage, read_write> c: array<{cr}>;\n\
         @compute @workgroup_size({workgroup})\n\
         fn main() {{\n\
         \x20   let ma = coopLoad<coop_mat{size}x{size}<{ab}, A>>(&a[0], {size}u);\n\
         \x20   let mb = coopLoad<coop_mat{size}x{size}<{ab}, B>>(&b[0], {size}u);\n\
         \x20   let mc = coopLoad<coop_mat{size}x{size}<{cr}, C>>(&c[0], {size}u);\n\
         \x20   let md = coopMultiplyAdd(ma, mb, mc);\n\
         \x20   coopStore(md, &c[0], {size}u);\n\
         }}\n"
    )
}

/// Exactly representable test values in f16, f32, i32 and u32 (multiples of 1/4 in [-1.25, 1.25] for floats, small
/// integers otherwise), so every product and sum below is exact and any error is the kernel's, not rounding's.
pub fn probe_values(len: usize, seed: usize, ty: &str) -> Vec<f64> {
    (0..len)
        .map(|i| {
            let r = ((i * 7 + seed * 5 + 3) % 11) as f64;
            match ty {
                "u32" => r,
                "i32" => r - 5.0,
                _ => (r - 5.0) / 4.0,
            }
        })
        .collect()
}

/// `A * B + C` for square column-major `size x size` matrices (element (row, col) at `col * size + row`).
pub fn mma_reference(size: usize, a: &[f64], b: &[f64], c: &[f64]) -> Vec<f64> {
    let mut d = vec![0.0; size * size];
    for col in 0..size {
        for row in 0..size {
            let mut acc = c[col * size + row];
            for k in 0..size {
                acc += a[k * size + row] * b[col * size + k];
            }
            d[col * size + row] = acc;
        }
    }
    d
}

/// f32 to IEEE binary16 bits, round to nearest even; normals, subnormals, zero, infinity and NaN.
pub fn f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let mut r = m >> shift;
        let rem = m & ((1 << shift) - 1);
        if rem > half || (rem == half && r & 1 == 1) {
            r += 1;
        }
        return sign | r as u16;
    }
    let mut r = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && r & 1 == 1) {
        r += 1; // may carry into the exponent, which is the correct rounding
    }
    sign | r as u16
}

pub fn f16_value(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let man = (h & 0x3ff) as f64;
    sign * match exp {
        0 => man * 2f64.powi(-24),
        0x1f => {
            if man == 0.0 {
                f64::INFINITY
            } else {
                f64::NAN
            }
        }
        e => (1.0 + man / 1024.0) * 2f64.powi(e - 15),
    }
}

fn encode(values: &[f64], ty: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for &v in values {
        match ty {
            "f16" => out.extend_from_slice(&f16_bits(v as f32).to_le_bytes()),
            "f32" => out.extend_from_slice(&(v as f32).to_le_bytes()),
            "i32" => out.extend_from_slice(&(v as i32).to_le_bytes()),
            _ => out.extend_from_slice(&(v as u32).to_le_bytes()),
        }
    }
    // Storage buffer sizes stay multiples of 4 bytes.
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn decode(bytes: &[u8], len: usize, ty: &str) -> Vec<f64> {
    (0..len)
        .map(|i| match ty {
            "f16" => f16_value(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])),
            "f32" => f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) as f64,
            "i32" => i32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) as f64,
            _ => u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) as f64,
        })
        .collect()
}

pub fn max_abs_diff(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)
}

/// Run `work` inside validation and internal error scopes; any captured error becomes `Err`.
fn scoped<T>(device: &wgpu::Device, work: impl FnOnce() -> T) -> Result<T, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let out = catch_unwind(AssertUnwindSafe(work));
    let mut errors = Vec::new();
    for guard in [validation, internal] {
        if let Some(e) = pollster::block_on(guard.pop()) {
            errors.push(e.to_string());
        }
    }
    match out {
        Err(p) => Err(format!("panic: {}", panic_text(&p))),
        Ok(_) if !errors.is_empty() => Err(errors.join("; ")),
        Ok(v) => Ok(v),
    }
}

pub fn probe_shape(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    p: &wgpu::CooperativeMatrixProperties,
    enabled: wgpu::Features,
    workgroup: u32,
) -> Probe {
    let (ab, cr) = (scalar_name(p.ab_type), scalar_name(p.cr_type));
    // Envelope, not bitwise (design §5.2); the inputs are exact, so a correct kernel lands well inside it.
    let mut probe = Probe { tolerance: if cr == "f16" { 1e-2 } else { 1e-4 }, ..Default::default() };
    if !(p.m_size == p.n_size && p.n_size == p.k_size && matches!(p.m_size, 8 | 16)) {
        probe.error = Some(format!(
            "not expressible in WGSL: naga 29 has only square coop_mat8x8 and coop_mat16x16, shape is {}x{}x{}",
            p.m_size, p.n_size, p.k_size
        ));
        return probe;
    }
    if (ab == "f16" || cr == "f16") && !enabled.contains(wgpu::Features::SHADER_F16) {
        probe.error = Some("needs SHADER_F16, which the adapter does not offer".into());
        return probe;
    }
    probe.expressible = true;
    let size = p.m_size as usize;
    let wgsl = probe_wgsl(p.m_size, ab, cr, workgroup);
    probe.wgsl = wgsl.clone();
    let pipeline = scoped(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("census coop probe"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(wgsl)),
        });
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("census coop probe"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        })
    });
    let pipeline = match pipeline {
        Ok(p) => p,
        Err(e) => {
            probe.error = Some(e);
            return probe;
        }
    };
    probe.compiled = true;

    let elems = size * size;
    let (va, vb, vc) = (probe_values(elems, 1, ab), probe_values(elems, 2, ab), probe_values(elems, 3, cr));
    let ran = scoped(device, || -> Result<Vec<u8>, String> {
        use wgpu::util::DeviceExt as _;
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
        let mk = |bytes: Vec<u8>| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: &bytes,
                usage: storage,
            })
        };
        let (ba, bb, bc) = (mk(encode(&va, ab)), mk(encode(&vb, ab)), mk(encode(&vc, cr)));
        let len = bc.size();
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: len,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = pipeline.get_bind_group_layout(0);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ba.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: bb.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: bc.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        enc.copy_buffer_to_buffer(&bc, 0, &staging, 0, len);
        queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("mapping the result failed: {}", e)),
            Err(_) => return Err("the result was never mapped".into()),
        }
        let data = staging.slice(..).get_mapped_range().to_vec();
        staging.unmap();
        Ok(data)
    });
    let bytes = match ran {
        Ok(Ok(b)) => b,
        Ok(Err(e)) | Err(e) => {
            probe.error = Some(format!("compiled, but the run failed: {}", e));
            return probe;
        }
    };
    probe.ran = true;
    let got = decode(&bytes, elems, cr);
    let want = mma_reference(size, &va, &vb, &vc);
    let want_swapped = mma_reference(size, &vb, &va, &vc);
    let err = max_abs_diff(&got, &want);
    probe.max_abs_error = Some(err);
    probe.max_abs_error_if_row_major = Some(max_abs_diff(&got, &want_swapped));
    probe.matches_reference = err <= probe.tolerance;
    if !probe.matches_reference {
        probe.error = Some(format!("ran, but max abs error {} exceeds {}", err, probe.tolerance));
    }
    probe
}
