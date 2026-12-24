//! A network-allowed `wj run` in the installed-binary sandbox reaches a loopback server on every OS (t-358ccc).
//!
//! The sandbox clears the child's environment. On Windows that once removed `SystemRoot`, without which Winsock cannot
//! load its service providers: every socket failed with os error 10106 before any connection was tried, so the
//! `--allow-network` promise could not hold on Windows however correct `wj` was. Here the test process serves one
//! HTTP response on a loopback port, and the sandboxed `wj` must fetch it.

#[path = "common/installed_sandbox.rs"]
mod installed_sandbox;

use installed_sandbox::{real_wj, Sandbox};
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn a_network_allowed_run_in_the_sandbox_reaches_a_loopback_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let mut req = Vec::new();
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nloopback").unwrap();
        String::from_utf8_lossy(&req).into_owned()
    });

    let sb = Sandbox::new(&real_wj());
    let cwd = &sb.cwds[0].1;
    let prog = cwd.join("m.wj");
    installed_sandbox::write(
        &prog,
        &format!(
            "use std::http\n\nfn main() {{\n    match http::get(\"http://127.0.0.1:{port}/hello\") {{\n        Ok(r) => println(\"status ${{r.status_code()}}\"),\n        Err(e) => println(\"ERR ${{e}}\"),\n    }}\n}}\n"
        ),
    );
    let o = sb.command(cwd).args(["run", "--interpret", "--allow-network"]).arg(&prog).output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(out.contains("status 200"), "the sandboxed run did not reach the loopback server:\n{out}");
    let req = server.join().unwrap();
    assert!(req.starts_with("GET /hello"), "unexpected request: {req:?}");
}
