//! G6: no GPU-library type crosses the package boundary (design/wj-gpu.md section 6).
//!
//! The public API of `wj_gpu` and its `.wji` surface must contain no `wgpu`, `naga`, `objc` or `ash`
//! identifier. Every `.rs` file under `src/` is scanned, in every subfolder. `wgpu_backend.rs` may use wgpu
//! inside its bodies, but every `pub` declaration in it is scanned, and `lib.rs` must keep the module private.
//! The scanner has its own self-tests below (a planted `pub fn raw(&self) -> &wgpu::Device` must be flagged),
//! and `scripts/verify-wj-gpu-mutations.sh` plants that mutant in the real tree and requires this gate red.
mod common;
use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use wj_gpu::backend::*;
use wj_gpu::Device;

const BANNED: [&str; 4] = ["wgpu", "naga", "objc", "ash"];

/// Replace comments and string literals with spaces (newlines kept), so only code identifiers remain.
fn code_only(text: &str) -> String {
    let b: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or('\0');
        if c == '/' && next == '/' {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == '*' {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if b[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
        } else if c == '"' {
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                }
                if i < b.len() && b[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i += 1;
            out.push(' ');
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn identifiers(code: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut cur = String::new();
    for c in code.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '_' {
            cur.push(c);
        } else if !cur.is_empty() {
            ids.push(std::mem::take(&mut cur));
        }
    }
    ids
}

fn banned_in(code: &str) -> Vec<String> {
    identifiers(code).into_iter().filter(|id| BANNED.contains(&id.as_str())).collect()
}

/// The text of each public declaration: from `pub` (not `pub(crate)`) to the end of its signature or field.
fn public_declarations(code: &str) -> Vec<String> {
    let mut decls = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let at_word_start = i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
        let rest: String = chars[i..chars.len().min(i + 4)].iter().collect();
        if at_word_start && rest == "pub " {
            let tail: String = chars[i..].iter().collect();
            let mut after_pub = tail["pub ".len()..].split_whitespace();
            let is_fn = after_pub.find(|w| !["const", "async", "unsafe", "extern"].contains(w)) == Some("fn");
            // A fn signature ends at its body or `;`; any other item ends at `{`, `;`, `,` or the closing `}`.
            let ends: &[char] = if is_fn { &['{', ';'] } else { &['{', ';', ',', '}'] };
            let end = tail.find(ends).unwrap_or(tail.len());
            decls.push(tail[..end].to_string());
            i += 4;
        } else {
            i += 1;
        }
    }
    decls
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().map(|e| e == "rs").unwrap_or(false) {
            out.push(p);
        }
    }
}

/// Offenders over a set of (name, text) sources. `backend_file` names the one file whose bodies may use
/// the GPU library: only its public declarations are scanned.
fn leaks(sources: &[(String, String)], backend_file: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, text) in sources {
        let code = code_only(text);
        let scanned: Vec<String> =
            if name.ends_with(backend_file) { public_declarations(&code) } else { vec![code] };
        for chunk in scanned {
            for id in banned_in(&chunk) {
                out.push(format!("{}: `{}`", name, id));
            }
        }
    }
    out
}

fn crate_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rs_files(&root.join("src"), &mut files);
    assert!(files.len() >= 8, "the scan found only {} source files; is the path wrong?", files.len());
    let mut out: Vec<(String, String)> =
        files.iter().map(|p| (p.strip_prefix(root).unwrap().display().to_string(), fs::read_to_string(p).unwrap())).collect();
    out.push(("wj_gpu.wji".to_string(), fs::read_to_string(root.join("wj_gpu.wji")).unwrap()));
    out
}

/// A hand-written backend proves the trait is implementable, and object-safe, from plain data alone.
struct Counting {
    calls: u32,
}

impl Backend for Counting {
    fn info(&self) -> AdapterInfo {
        AdapterInfo { name: "Counting".into(), backend: "test".into(), driver: String::new(), kind: DeviceKind::Discrete, native_f64: false }
    }
    fn supports_precise_math(&self) -> bool { true }
    fn supports_native_f64(&self) -> bool { false }
    fn limits(&self) -> Limits { Limits::WEBGPU_DEFAULT }
    fn create_buffer(&mut self, _k: BufferKind, _s: u64) -> Result<u64, String> { self.calls += 1; Ok(self.calls as u64) }
    fn write_buffer(&mut self, _i: u64, _o: u64, _d: &[u8]) -> Result<(), String> { Ok(()) }
    fn read_buffer(&mut self, _i: u64, _o: u64, l: u64) -> Result<Vec<u8>, String> { Ok(vec![7; l as usize]) }
    fn create_texture(&mut self, _d: &TextureDesc) -> Result<u64, String> { Err("none".into()) }
    fn write_texture(&mut self, _i: u64, _m: u32, _d: &[u8]) -> Result<(), String> { Ok(()) }
    fn read_texture_padded(&mut self, _i: u64, _m: u32) -> Result<PaddedImage, String> { Err("none".into()) }
    fn create_shader(&mut self, _w: &str) -> Result<u64, String> { Err("none".into()) }
    fn create_compute_pipeline(&mut self, _s: u64, _e: &str) -> Result<u64, String> { Err("none".into()) }
    fn create_render_pipeline(&mut self, _d: &RenderPipelineDesc) -> Result<u64, String> { Err("none".into()) }
    fn submit(&mut self, _p: &PassDesc) -> Result<(), String> { Ok(()) }
    fn release(&mut self, _k: ResourceKind, _i: u64) {}
    fn release_all(&mut self) {}
    fn live_resources(&self) -> u64 { self.calls as u64 }
}

#[test]
fn a_plain_data_backend_drives_the_device() {
    let mut d = Device::new(Box::new(Counting { calls: 0 })).unwrap();
    let b = d.create_buffer("storage", 4).unwrap();
    assert_eq!(d.read_buffer(b, 0, 4).unwrap(), vec![7, 7, 7, 7]);
}

#[test]
fn no_gpu_library_name_in_the_public_api_or_the_wji() {
    let leaked = leaks(&crate_sources(), "wgpu_backend.rs");
    assert!(leaked.is_empty(), "GPU library names leaked into the public surface: {:?}", leaked);
}

#[test]
fn the_wgpu_backend_module_is_private() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib = code_only(&fs::read_to_string(root.join("src/lib.rs")).unwrap());
    for line in lib.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let public_mod = words.windows(3).any(|w| w[0] == "pub" && w[1] == "mod" && w[2].starts_with("wgpu_backend"));
        assert!(!public_mod, "wgpu_backend must stay a private module (reach it through Device::open): {}", line);
        let reexport = words.contains(&"pub") && words.contains(&"use") && line.contains("wgpu_backend");
        assert!(!reexport, "nothing from wgpu_backend may be re-exported: {}", line);
    }
}

// ---- Self-tests: the scanner must flag the design's own mutation and its relatives -------------------------

fn flagged(name: &str, text: &str) -> bool {
    !leaks(&[(name.to_string(), text.to_string())], "wgpu_backend.rs").is_empty()
}

#[test]
fn scanner_flags_the_design_mutant_a_raw_device_accessor() {
    assert!(flagged("src/device.rs", "impl Device { pub fn raw(&self) -> &wgpu::Device { &self.d } }"));
    assert!(flagged("src/device.rs", "#[cfg(feature = \"wgpu-backend\")]\npub fn raw(&self) -> &wgpu::Device { todo!() }"));
}

#[test]
fn scanner_flags_a_public_signature_in_the_backend_file_but_not_its_bodies() {
    assert!(flagged("src/wgpu_backend.rs", "impl WgpuBackend { pub fn raw(&self) -> &wgpu::Device { &self.d } }"));
    assert!(flagged("src/wgpu_backend.rs", "pub struct WgpuBackend { pub adapter: wgpu::Adapter }"));
    assert!(flagged("src/wgpu_backend.rs", "pub fn build(a: wgpu::Adapter) -> Result<WgpuBackend, String> { todo!() }"));
    assert!(flagged("src/wgpu_backend.rs", "pub type Raw = wgpu::Device;"));
    assert!(!flagged("src/wgpu_backend.rs", "pub fn open() -> Result<WgpuBackend, String> { let i = wgpu::Instance::default(); todo!() }\nfn private(a: wgpu::Adapter) {}"));
}

#[test]
fn scanner_flags_the_other_library_names_and_the_surface_file() {
    for name in ["naga", "objc", "ash"] {
        assert!(flagged("src/formats.rs", &format!("use {}::Thing;", name)), "{}", name);
    }
    assert!(flagged("wj_gpu.wji", "pub fn raw(&self) -> wgpu::Device"));
    assert!(flagged("src/sub/nested.rs", "type T = wgpu::Buffer;"));
}

#[test]
fn scanner_ignores_comments_and_strings_and_similar_words() {
    assert!(!flagged("src/device.rs", "// wgpu::Device is mentioned in prose\n/* naga */ fn ok() { let s = \"wgpu::Device\"; }"));
    assert!(!flagged("src/device.rs", "#[cfg(feature = \"wgpu-backend\")]\nfn ok() { let a = wgpu_backend_like; let b = splash; let c = ashes; }"));
}

#[test]
fn scan_recurses_into_subfolders() {
    let dir = std::env::temp_dir().join(format!("wj_gpu_g6_{}", std::process::id()));
    let nested = dir.join("a").join("b");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("deep.rs"), "pub fn raw() -> &'static wgpu::Device { todo!() }").unwrap();
    let mut files = Vec::new();
    rs_files(&dir, &mut files);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(files.len(), 1, "a file two folders down must be found");
}

/// The one file that names wgpu keeps it inside: no public item's signature (from `pub` to its `{` or `;`) names a
/// `wgpu::` type, so nothing outside this package can hold one. `pub(crate)` items are inside and allowed.
#[test]
fn the_wgpu_backend_publishes_no_wgpu_type() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wgpu_backend.rs");
    let text = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().map(|l| l.split("//").next().unwrap_or("")).collect();
    let mut offenders = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if !t.starts_with("pub ") {
            continue;
        }
        let mut sig = String::new();
        for l in &lines[n..] {
            sig.push_str(l);
            if l.contains('{') || l.contains(';') {
                break;
            }
        }
        let sig = sig.split('{').next().unwrap_or("");
        if sig.contains("wgpu::") {
            offenders.push(format!("{}:{}: {}", path.display(), n + 1, t));
        }
    }
    assert!(offenders.is_empty(), "public items in wgpu_backend.rs name GPU library types: {offenders:?}");
}

/// `list_adapters` and `open` enumerate one backend set, so the index `pick_adapter(&list_adapters())` gives (the
/// worker's `adapters` evidence) is the adapter `open` takes: every `enumerate_adapters` call names `backends()`.
#[test]
fn adapter_listing_and_open_enumerate_the_same_backends() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wgpu_backend.rs");
    let code = code_only(&fs::read_to_string(&path).unwrap());
    let calls: Vec<&str> = code.split("enumerate_adapters(").skip(1).collect();
    assert!(calls.len() >= 2, "expected the listing and the open to enumerate adapters, found {} call(s)", calls.len());
    for (n, rest) in calls.iter().enumerate() {
        assert!(rest.starts_with("backends())"), "enumerate_adapters call {} does not use backends(): enumerate_adapters({}", n + 1, &rest[..rest.len().min(60)]);
    }
    assert!(code.contains("fn backends() -> wgpu::Backends {"), "the shared backend set must be one fn, backends()");
}

#[test]
fn public_handles_are_plain_copy_data() {
    fn plain<T: Copy + Send + 'static>() {}
    plain::<wj_gpu::Handle>();
    let mut d = device();
    let h = d.create_buffer("uniform", 16).unwrap();
    let copy = h;
    assert_eq!(h, copy);
}
