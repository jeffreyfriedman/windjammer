//! `http::post_json` and `http::parse_query_string` of `windjammer_runtime::http` in the interpreter (t-7e6a12), with the
//! results the compiled build gives.
//!
//! Oracle for `post_json`: a plain `std::net::TcpListener` plays the server and keeps the bytes the client sent. The
//! runtime's reqwest `.json(body)` sends the body's JSON text under `Content-Type: application/json`; the interpreter must
//! send the same. By default the capability gate stops the call before it is made, as it does for `http::get`; past the
//! gate, a refused network and an unrecorded mock entry are the `Err` value. `parse_query_string` is form-urlencoded (`+`
//! and `%20` are spaces, a repeated key keeps its last value, `None` is empty).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::io::{Read, Write};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(tag: &str, args: &[&str], body: &str) -> (i32, String, String) {
    let dir = Scratch::new(&format!("http-names-{tag}"));
    let f = dir.join("prog.wj");
    std::fs::write(&f, format!("use std::http\nuse std::json\n\nfn main() {{\n{body}\n}}\n")).unwrap();
    let o = Command::new(WJ).arg("run").args(args).arg(&f).current_dir(dir.path()).env_remove("WJ_CAPS").output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

/// One request kept, answered `200` with the body `got it`.
fn server() -> (u16, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = s.read(&mut buf).unwrap_or(0);
            seen.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&seen).to_string();
            if n == 0 {
                break;
            }
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let want = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                    .unwrap_or(0);
                if body.len() >= want {
                    break;
                }
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ngot it").unwrap();
        String::from_utf8_lossy(&seen).to_string()
    });
    (port, h)
}

const POST: &str = r#"    match json::parse("{\"n\":1,\"s\":\"x\"}") {
        Ok(body) => match http::post_json("URL", body) {
            Ok(r) => println("${r.status_code()} ${r.text().unwrap_or("")}"),
            Err(e) => println("error ${e}"),
        },
        Err(e) => println("bad json ${e}"),
    }"#;

#[test]
fn post_json_sends_the_json_text_as_application_json() {
    let (port, srv) = server();
    let (code, out, err) = run("send", &["--interpret", "--allow-network"], &POST.replace("URL", &format!("http://127.0.0.1:{port}/in")));
    assert_eq!((code, out.as_str()), (0, "200 got it\n"), "{err}");
    let seen = srv.join().unwrap();
    assert!(seen.starts_with("POST /in HTTP/1.1"), "{seen}");
    assert!(seen.to_ascii_lowercase().contains("content-type: application/json"), "{seen}");
    let sent = seen.split_once("\r\n\r\n").unwrap().1;
    let v: serde_json::Value = serde_json::from_str(sent).unwrap();
    assert_eq!(v, serde_json::json!({"n": 1, "s": "x"}), "{seen}");
}

#[test]
fn post_json_error_paths_are_the_err_value() {
    let denied = POST.replace("URL", "http://127.0.0.1:9/none");
    let (code, out, err) = run("gate", &["--interpret"], &denied);
    assert_eq!((code, out.as_str()), (126, ""), "{err}");
    assert!(err.contains("capability denied: net.connect(127.0.0.1)"), "{err}");
    let (code, out, err) = run("denied", &["--interpret", "--caps", "off"], &denied);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("error ") && out.contains("network access is disabled"), "{out}{err}");
    let dir = Scratch::new("http-names-mock");
    let mock = dir.join("mock.json");
    std::fs::write(&mock, r#"[{"method":"POST","url":"http://api.test/in","status":201,"body":"made"}]"#).unwrap();
    let m = mock.to_str().unwrap();
    let (code, out, err) = run("mock", &["--interpret", "--mock-http", m], &POST.replace("URL", "http://api.test/in"));
    assert_eq!((code, out.as_str()), (0, "201 made\n"), "{err}");
    let (code, out, err) = run("unrecorded", &["--interpret", "--mock-http", m], &POST.replace("URL", "http://api.test/other"));
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("error ") && out.contains("no response recorded for POST http://api.test/other"), "{out}{err}");
}

/// A body that has no JSON text is the runtime's `HttpError::Other`, not a bare string: the program can match on it.
#[test]
fn post_json_of_an_unencodable_body_is_an_http_error() {
    let (code, out, err) = run(
        "unencodable",
        &["--interpret", "--caps", "off"],
        "    let m = HashMap::from([((1, 2), 3)])\n    match http::post_json(\"http://127.0.0.1:9/none\", m) {\n        Ok(_) => println(\"sent\"),\n        Err(e) => println(\"${e.is_retryable()} ${e}\"),\n    }",
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("false ") && !out.contains("network access"), "{out}{err}");
}

#[test]
fn parse_query_string_is_form_urlencoded() {
    let (code, out, err) = run(
        "query",
        &["--interpret"],
        "    let m = http::parse_query_string(Some(\"a=1&b=x%20y&q=a+b&a=2&flag\"))\n    println(\"${m.len()} ${m.get(\"a\").unwrap_or(\"-\")} ${m.get(\"b\").unwrap_or(\"-\")} ${m.get(\"q\").unwrap_or(\"-\")} [${m.get(\"flag\").unwrap_or(\"-\")}] ${m.get(\"zz\").unwrap_or(\"-\")}\")\n    let none = http::parse_query_string(None)\n    println(\"${none.len()}\")\n    let empty = http::parse_query_string(Some(\"\"))\n    println(\"${empty.len()}\")",
    );
    assert_eq!((code, out.as_str()), (0, "4 2 x y a b [] -\n0\n0\n"), "{err}");
}
