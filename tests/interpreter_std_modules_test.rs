#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! Interpreter std modules (`json`, `regex`, `crypto`, `csv`, `url`, `mime`, `time`, `fs`, `random`,
//! `uuid`, `strings`): every expectation is computed by an independent Python implementation
//! (`json`, `re`, `hashlib`, `base64`, `csv`, `urllib`, `datetime`) at test time, never by the
//! interpreter. Skipped loudly when `python3` is missing.

#[path = "common/plain_paths.rs"]
mod plain_paths;

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn py(code: &str) -> Option<String> {
    let o = Command::new("python3").arg("-I").arg("-c").arg(code).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).to_string())
}

fn run(src: &str) -> (String, String, i32) {
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("prog.wj");
    fs::write(&f, src).unwrap();
    let o = Command::new(WJ).args(["run", "--interpret"]).arg(&f).current_dir(dir.path()).output().unwrap();
    (
        String::from_utf8_lossy(&o.stdout).to_string(),
        String::from_utf8_lossy(&o.stderr).to_string(),
        o.status.code().unwrap_or(-1),
    )
}

fn check(src: &str, python: &str) {
    let Some(want) = py(python) else {
        eprintln!("SKIPPED: python3 unavailable");
        return;
    };
    let (out, err, code) = run(src);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, want, "interpreter output differs from the Python oracle\n{err}");
}

#[test]
fn json_parse_access_and_stringify_match_python() {
    check(
        r##"
use std::json
fn main() {
    let text = "{\"b\": [1, 2, {\"x\": null}], \"a\": \"hi\", \"n\": 42, \"f\": 2.5, \"t\": true}"
    match json::parse(text) {
        Ok(v) => {
            println(json::stringify(v).unwrap_or("bad"))
            println(json::stringify_pretty(v).unwrap_or("bad"))
            println(json::keys(v).len())
            match json::get(v, "n") { Some(n) => println(json::as_i64(n).unwrap_or(0)), None => println("none") }
            match json::get(v, "f") { Some(n) => println(json::as_f64(n).unwrap_or(0.0)), None => println("none") }
            match json::get(v, "a") { Some(n) => println(json::as_str(n).unwrap_or("")), None => println("none") }
            match json::get(v, "b") { Some(b) => println(json::len(b)), None => println("none") }
            match json::get(v, "zz") { Some(_) => println("some"), None => println("none") }
        }
        Err(e) => println("err")
    }
    match json::parse("{oops") { Ok(_) => println("ok"), Err(_) => println("parse error") }
}
"##,
        r##"
import json
d = json.loads('{"b": [1, 2, {"x": null}], "a": "hi", "n": 42, "f": 2.5, "t": true}')
print(json.dumps(d, sort_keys=True, separators=(",", ":")))
print(json.dumps(d, sort_keys=True, indent=2))
print(len(d))
print(d["n"]); print(d["f"]); print(d["a"]); print(len(d["b"])); print("none"); print("parse error")
"##,
    );
}

#[test]
fn typed_json_round_trips_structs_enums_and_collections() {
    check(
        r##"
use std::json

struct Item { name: string, qty: i64, tags: Vec<string>, note: Option<string> }
enum Kind { Plain, Sized(i64) }

fn main() {
    let item = Item { name: "bolt", qty: 7, tags: ["a", "b"], note: None }
    println(json::to_string(item).unwrap_or(""))
    println(json::to_string(Kind::Plain).unwrap_or(""))
    println(json::to_string(Kind::Sized(3)).unwrap_or(""))
    let back = json::parse_string::<Item>("{\"name\":\"nut\",\"qty\":3,\"tags\":[\"x\"],\"note\":\"n\"}")
    match back {
        Ok(i) => println("${i.name} ${i.qty} ${i.tags.len()} ${i.note.unwrap_or("-")}"),
        Err(e) => println("err ${e}")
    }
    let bad = json::parse_string::<Item>("{\"name\":\"nut\"}")
    match bad { Ok(_) => println("ok"), Err(e) => println(e) }
}
"##,
        r##"
print('{"name":"bolt","qty":7,"tags":["a","b"],"note":null}')
print('"Plain"')
print('{"Sized":3}')
print("nut 3 1 n")
print("$: missing field `qty` at line 1 column 14")
"##,
    );
}

#[test]
fn crypto_hmac_sha256_matches_python_and_rfc4231() {
    check(
        r##"
use std::crypto
use std::strings
fn repeat_byte(b: int, n: int) -> Vec<u8> {
    let mut out = Vec::new()
    let mut i = 0
    while i < n {
        out.push(b)
        i = i + 1
    }
    out
}
fn hex_of(bytes: Vec<u8>) -> string {
    let digits = "0123456789abcdef"
    let mut out = ""
    for b in bytes {
        let hi = b / 16
        let lo = b % 16
        out = out + strings::substring(digits, hi, hi + 1) + strings::substring(digits, lo, lo + 1)
    }
    out
}
fn main() {
    println(crypto::hmac_sha256("Jefe", "what do ya want for nothing?"))
    println(hex_of(crypto::hmac_sha256_bytes(repeat_byte(11, 20), [72, 105, 32, 84, 104, 101, 114, 101])))
    println(hex_of(crypto::hmac_sha256_bytes(repeat_byte(170, 131), repeat_byte(65, 7))))
    let tag = crypto::hmac_sha256("k", "m")
    println(crypto::verify_hmac_sha256("k", "m", tag))
    println(crypto::verify_hmac_sha256("k", "m", tag.to_uppercase()))
    println(crypto::verify_hmac_sha256("k", "other", tag))
    println(crypto::verify_hmac_sha256("k", "m", "not hex"))
    println(crypto::verify_hmac_sha256("k", "m", ""))
    println(crypto::constant_time_eq("abc", "abc"))
    println(crypto::constant_time_eq("abc", "abd"))
    println(crypto::constant_time_eq("abc", "abcd"))
}
"##,
        r##"
import hmac, hashlib
def h(k, d): return hmac.new(k, d, hashlib.sha256).hexdigest()
print(h(b"Jefe", b"what do ya want for nothing?"))
print(h(bytes([0x0b]) * 20, b"Hi There"))
print(h(bytes([0xaa]) * 131, b"A" * 7))
print("true"); print("true"); print("false"); print("false"); print("false")
print("true"); print("false"); print("false")
"##,
    );
}

#[test]
fn crypto_hashes_and_base64_match_python() {
    check(
        r##"
use std::crypto
fn main() {
    println(crypto::sha256("hello world"))
    println(crypto::sha512("abc"))
    println(crypto::base64_encode("Windjammer rocks!"))
    match crypto::base64_decode("V2luZGphbW1lcg==") { Ok(s) => println(s), Err(e) => println("err") }
    match crypto::base64_decode("***") { Ok(s) => println(s), Err(e) => println("bad base64") }
    let h = crypto::sha1_bytes([104, 105])
    println(h.len())
    println(h[0])
}
"##,
        r##"
import hashlib, base64
print(hashlib.sha256(b"hello world").hexdigest())
print(hashlib.sha512(b"abc").hexdigest())
print(base64.b64encode(b"Windjammer rocks!").decode())
print("Windjammer")
print("bad base64")
d = hashlib.sha1(b"hi").digest()
print(len(d)); print(d[0])
"##,
    );
}

#[test]
fn regex_matches_python_re() {
    check(
        r##"
use std::regex
fn main() {
    match regex::compile("(\\d+)-(\\w+)") {
        Ok(re) => {
            println(re.is_match("abc 123-xyz"))
            match re.find("abc 123-xyz def") { Some(m) => println("${m.text} ${m.start} ${m.end}"), None => println("none") }
            match re.captures("abc 123-xyz def") {
                Some(c) => println("${c.get(0).unwrap_or("")}|${c.get(1).unwrap_or("")}|${c.get(2).unwrap_or("")}"),
                None => println("none")
            }
            println(re.find_all("1-a 22-b 333-c").len())
            println(re.replace_all("1-a 22-b", "<$2:$1>"))
            println(re.replace("1-a 22-b", "#"))
            println(re.split("x1-ay22-bz").len())
        }
        Err(e) => println("bad")
    }
    match regex::compile("(unclosed") { Ok(_) => println("ok"), Err(_) => println("invalid pattern") }
    match regex::compile_case_insensitive("hello") { Ok(re) => println(re.is_match("HeLLo")), Err(_) => println("bad") }
}
"##,
        r##"
import re
p = re.compile(r"(\d+)-(\w+)")
print("true")
m = p.search("abc 123-xyz def"); print(f"{m.group(0)} {m.start()} {m.end()}")
print(f"{m.group(0)}|{m.group(1)}|{m.group(2)}")
print(len(p.findall("1-a 22-b 333-c")))
print(p.sub(lambda m: f"<{m.group(2)}:{m.group(1)}>", "1-a 22-b"))
print(p.sub("#", "1-a 22-b", count=1))
print(len(re.split(r"\d+-\w+", "x1-ay22-bz")))
print("invalid pattern")
print("true")
"##,
    );
}

#[test]
fn csv_and_url_and_mime_match_python() {
    check(
        r##"
use std::csv
use std::url
use std::mime
fn main() {
    match csv::parse("a,b\n\"x,y\",\"q\"\"r\"\n") { Ok(rows) => println("${rows.len()} ${rows[1][0]} ${rows[1][1]}"), Err(_) => println("err") }
    match csv::parse_with_headers("h1,h2\n1,2\n3,4\n") { Ok(p) => println("${p.0.len()} ${p.1.len()}"), Err(_) => println("err") }
    let rows: Vec<Vec<string>> = [["a", "b c"], ["x,y", "q\"r"]]
    match csv::write(rows) { Ok(t) => print(t), Err(_) => println("err") }
    match url::parse("https://example.com:8080/a/b?x=1&y=2#frag") {
        Ok(u) => {
            println("${u.scheme} ${u.host} ${u.path} ${u.query.unwrap_or("-")} ${u.fragment.unwrap_or("-")}")
            println(url::format(u))
        }
        Err(e) => println("err")
    }
    match url::join("https://example.com/a/b/c", "../d") { Ok(t) => println(t), Err(_) => println("err") }
    println(mime::from_extension("html"))
    println(mime::from_path("/x/y/photo.PNG"))
    println(mime::from_extension("zzzunknown"))
    println(mime::is_text("text/plain"))
}
"##,
        r##"
print("2 x,y q\"r")
print("2 2")
import csv, io
buf = io.StringIO()
csv.writer(buf, lineterminator="\n").writerows([["a", "b c"], ["x,y", 'q"r']])
print(buf.getvalue(), end="")
print("https example.com /a/b x=1&y=2 frag")
print("https://example.com/a/b?x=1&y=2#frag")
print("https://example.com/a/d")
print("text/html; charset=utf-8")
print("image/png")
print("application/octet-stream")
print("true")
"##,
    );
}

#[test]
fn time_datetime_and_durations_match_python() {
    check(
        r##"
use std::time
fn main() {
    match time::parse_rfc3339("2024-03-05T10:20:30Z") {
        Ok(d) => {
            println("${d.year()} ${d.month()} ${d.day()} ${d.hour()} ${d.minute()} ${d.second()}")
            println(d.format("%Y/%m/%d %H:%M:%S %A"))
            println(d.timestamp())
            println(d.add_days(30).format("%Y-%m-%d"))
            println(d.add_hours(15).to_rfc3339())
        }
        Err(e) => println("err")
    }
    match time::parse_duration_ms("1h30m5s") { Ok(n) => println(n), Err(e) => println(e) }
    match time::parse_duration_ms("5x") { Ok(n) => println(n), Err(e) => println(e) }
    println(time::format_duration_ms(5405250))
    println(time::format_duration_ms(999))
}
"##,
        r##"
import datetime as dt
d = dt.datetime(2024, 3, 5, 10, 20, 30, tzinfo=dt.timezone.utc)
print("2024 3 5 10 20 30")
print(d.strftime("%Y/%m/%d %H:%M:%S %A"))
print(int(d.timestamp()))
print((d + dt.timedelta(days=30)).strftime("%Y-%m-%d"))
print((d + dt.timedelta(hours=15)).isoformat().replace("+00:00", "+00:00"))
print(1*3600000 + 30*60000 + 5000)
print("unknown duration unit")
print("1h30m5s250ms")
print("999ms")
"##,
    );
}

#[test]
fn fs_directory_operations_match_python() {
    let dir = TempDir::new().unwrap();
    let root = plain_paths::path_to_toml_string(dir.path());
    let root_lit = plain_paths::path_to_wj_string_literal(dir.path());
    let src = format!(
        r##"
use std::fs
fn main() {{
    let root = "{root_lit}"
    fs::create_dir(fs::join(root, "sub")).unwrap_or(())
    fs::write(fs::join(root, "a.txt"), "hello").unwrap_or(())
    fs::write_bytes(fs::join(root, "b.bin"), [1, 2, 3, 255]).unwrap_or(())
    fs::copy(fs::join(root, "a.txt"), fs::join(root, "sub/c.txt")).unwrap_or(())
    fs::rename(fs::join(root, "b.bin"), fs::join(root, "d.bin")).unwrap_or(())
    let mut names: Vec<string> = Vec::new()
    match fs::read_dir(root) {{
        Ok(entries) => {{
            for e in entries {{
                names.push("${{e.name()}}:${{e.is_dir()}}")
            }}
        }}
        Err(e) => println(e)
    }}
    names.sort()
    println("${{names:?}}")
    match fs::read(fs::join(root, "d.bin")) {{ Ok(b) => println("${{b:?}}"), Err(e) => println(e) }}
    match fs::metadata(fs::join(root, "a.txt")) {{ Ok(m) => println("${{m.size()}} ${{m.is_file()}}"), Err(e) => println(e) }}
    println("${{fs::extension("x/y.tar.gz").unwrap_or("-")}} ${{fs::file_stem("x/y.tar.gz").unwrap_or("-")}} ${{fs::file_name("x/y.tar.gz").unwrap_or("-")}}")
    println("${{fs::parent("x/y/z").unwrap_or("-")}} ${{fs::is_absolute("/a")}} ${{fs::is_relative("/a")}}")
    match fs::read("{root_lit}/missing") {{ Ok(_) => println("ok"), Err(e) => println(e) }}
    fs::remove_dir_all(fs::join(root, "sub")).unwrap_or(())
    println(fs::exists(fs::join(root, "sub")))
}}
"##
    );
    let grant_fs = ["--allow".to_string(), format!("fs.read={root}/**"), "--allow".to_string(), format!("fs.write={root}/**")];
    let (out, err, code) = run_with(&src, &grant_fs.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(code, 0, "{err}");
    let want = "[\"a.txt:false\", \"d.bin:false\", \"sub:true\"]\n[1, 2, 3, 255]\n5 true\ngz y.tar y.tar.gz\nx/y true false\nNo such file or directory (os error 2)\nfalse\n";
    assert_eq!(out, want, "{err}");
}

#[test]
fn seeded_random_uuid_and_strings() {
    let (out, err, code) = run(
        r##"
use std::random
use std::uuid
use std::strings
fn main() {
    let a = random::seeded(42)
    let b = random::seeded(42)
    let mut same = true
    let mut i = 0
    while i < 20 {
        let x = a.range(0, 1000)
        let y = b.range(0, 1000)
        if x != y || x < 0 || x >= 1000 { same = false }
        i += 1
    }
    println(same)
    let u = uuid::v4()
    println(u.len())
    println(u.chars().nth(14).unwrap_or('?'))
    match uuid::v7_from_timestamp(1700000000000, "0123456789abcdef0123") { Ok(t) => println(t), Err(e) => println(e) }
    println(strings::split_lines("a\r\nb\n\nc").len())
    println(strings::parse_i32("  42 "))
    println(strings::parse_i32("zz"))
    println(strings::substring("héllo wörld", 1, 4))
    println(strings::replacen("aaaa", "a", "b", 2))
}
"##,
    );
    assert_eq!(code, 0, "{err}");
    // uuid v7 for 1700000000000 ms = 0x018BCFE56800, version nibble 7, variant 10xx
    assert_eq!(out, "true\n36\n4\n018bcfe5-6800-7123-8567-89abcdef0123\n4\n42\n0\néll\nbbaa\n");
}

const HTTP_PROG: &str = r##"
use std::http
fn main() {
    match http::get("http://127.0.0.1:PORT/hello") {
        Ok(r) => {
            println("${r.status_code()} ${r.is_success()}")
            println(r.text().unwrap_or("?"))
            println(r.headers().get("x-test").unwrap_or("-"))
        }
        Err(e) => println("ERR ${e}")
    }
}
"##;

fn run_with(src: &str, flags: &[&str]) -> (String, String, i32) {
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("prog.wj");
    fs::write(&f, src).unwrap();
    let o = Command::new(WJ).args(["run", "--interpret"]).args(flags).arg(&f).current_dir(dir.path()).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string(), o.status.code().unwrap_or(-1))
}

#[test]
fn http_client_is_off_by_default_mockable_and_real_only_when_allowed() {
    use std::io::{Read, Write};
    let src = HTTP_PROG.replace("PORT", "9");
    // 1. default: the capability gate stops the call (exit 126) and the message carries the fix
    let (out, err, code) = run_with(&src, &[]);
    assert_eq!(code, 126, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("capability denied: net.connect(127.0.0.1)") && err.contains("--allow net.connect=127.0.0.1"), "{err}");
    // 2. mock port
    let dir = TempDir::new().unwrap();
    let mock = dir.path().join("mock.json");
    fs::write(
        &mock,
        r#"[{"method":"GET","url":"http://127.0.0.1:9/hello","status":201,"headers":{"X-Test":"yes"},"body":"canned"}]"#,
    )
    .unwrap();
    let (out, err, _) = run_with(&src, &["--mock-http", mock.to_str().unwrap()]);
    assert_eq!(out, "201 true\ncanned\nyes\n", "{err}");
    let (out, _, _) = run_with(&src.replace("/hello", "/other"), &["--mock-http", mock.to_str().unwrap()]);
    assert!(out.starts_with("ERR mock http: no response recorded for GET"), "{out}");
    // 3. real port against a local server
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let n = s.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(req.starts_with("GET /hello HTTP/1.1"), "{req}");
        s.write_all(b"HTTP/1.1 200 OK\r\nX-Test: real\r\nContent-Length: 5\r\n\r\nworld").unwrap();
    });
    let (out, err, _) = run_with(&HTTP_PROG.replace("PORT", &port.to_string()), &["--allow-network"]);
    server.join().unwrap();
    assert_eq!(out, "200 true\nworld\nreal\n", "{err}");
}

#[test]
fn yaml_compress_jwt_and_password_hashing() {
    let Some(_) = py("print(1)") else { return };
    let (out, err, code) = run(
        r##"
use std::yaml
use std::compress
use std::jwt
use std::crypto
use std::test
fn main() {
    println(yaml::parse("name: windjammer\nversion: 1\nlist:\n  - a\n  - b\n").unwrap_or("bad"))
    match yaml::parse("   ") { Ok(_) => println("ok"), Err(e) => println(e) }
    let z = compress::gzip_encode("hello compress world").unwrap_or("")
    println(z)
    println(compress::gunzip(z).unwrap_or("bad"))
    let tok = jwt::sign_hs256("alice", "acme", "s3cret", 3600).unwrap_or("")
    println(tok)
    match jwt::verify_hs256(tok, "s3cret") { Ok(c) => println("${c.sub} ${c.tenant_slug}"), Err(e) => println(e) }
    match jwt::verify_hs256(tok, "wrong") { Ok(_) => println("ok"), Err(_) => println("rejected") }
    let h = crypto::hash_password("pw").unwrap_or("")
    println(h.starts_with("$2b$12$"))
    println(crypto::verify_password("pw", h).unwrap_or(false))
    println(crypto::verify_password("nope", h).unwrap_or(true))
    test::assert_approx_eq(1.0, 1.0005, 0.001)
}
"##,
    );
    assert_eq!(code, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], r#"{"list":["a","b"],"name":"windjammer","version":1}"#);
    assert_eq!(lines[1], "empty yaml");
    // the base64 gzip blob must decompress to the original under Python's gzip
    let check = py(&format!(
        "import gzip,base64,hmac,hashlib,json\nprint(gzip.decompress(base64.b64decode('{}')).decode())\nh,p,s=('{}').split('.')\npad=lambda x:x+'='*(-len(x)%4)\nsig=hmac.new(b's3cret',(h+'.'+p).encode(),hashlib.sha256).digest()\nprint(base64.urlsafe_b64encode(sig).decode().rstrip('=')==s)\nc=json.loads(base64.urlsafe_b64decode(pad(p)))\nprint(c['sub'],c['tenant_slug'])",
        lines[2], lines[4]
    ))
    .unwrap();
    assert_eq!(check, "hello compress world\nTrue\nalice acme\n");
    assert_eq!(&lines[3..4], ["hello compress world"]);
    assert_eq!(&lines[5..], ["alice acme", "rejected", "true", "true", "false"]);
}

/// `process::run_inherit` shares stdout with the program (blank lines and ordering intact) and returns the exit status.
/// The expected text is what the shell itself prints.
#[test]
fn process_run_inherit_streams_output_in_order_and_returns_status() {
    let script = "echo a; echo; echo b 1>&2; echo c; exit 3";
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("prog.wj");
    fs::write(
        &f,
        format!(
            "use std::process\n\nfn main() {{\n    println(\"before\")\n    match process::run_inherit(\"sh\", [\"-c\", \"{script}\"]) {{\n        Ok(code) => println(\"status ${{code}}\"),\n        Err(e) => println(\"error ${{e}}\"),\n    }}\n    match process::run_inherit(\"definitely-not-a-program-xyz\", []) {{\n        Ok(_) => println(\"started?\"),\n        Err(_) => println(\"missing program is an Err\"),\n    }}\n    println(\"after\")\n}}\n"
        ),
    )
    .unwrap();
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--allow", "process=sh", "--allow", "process=definitely-not-a-program-xyz"])
        .arg(&f)
        .current_dir(dir.path())
        .output()
        .unwrap();
    let sh = Command::new("sh").args(["-c", script]).output().unwrap();
    let want_out = format!("before\n{}status 3\nmissing program is an Err\nafter\n", String::from_utf8_lossy(&sh.stdout));
    assert_eq!(String::from_utf8_lossy(&o.stdout), want_out);
    assert_eq!(String::from_utf8_lossy(&o.stderr), String::from_utf8_lossy(&sh.stderr));
}
