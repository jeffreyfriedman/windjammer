//! `csv.parse_with_headers` and `csv.write_with_headers` are declared in `std/csv.wj` and ran interpreted, but the
//! compiled runtime had no such function, so `wj build` failed with WJ0002. `wj run --verify` runs the
//! program in both engines and fails when either cannot run it or their output differs.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

/// The output of `wj run --verify` on `program`.
fn verified(name: &str, program: &str) -> String {
    let dir = Scratch::new(name);
    let file = dir.join("prog.wj");
    std::fs::write(&file, program).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify"])
        .arg(&file)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.into_owned()
}

const PROGRAM: &str = r#"use std::csv

fn main() {
    println("${csv.parse_with_headers("label,value\na,1\n"):?}")
    println("${csv::parse_with_headers(""):?}")
    println("${csv.parse_with_headers("a,b\n1\n").is_err()}")
    let headers = ["label", "value"]
    let rows = [["a, b", "1"], ["c", "2"]]
    match csv.write_with_headers(headers, rows) {
        Ok(text) => {
            print(text)
            println("${csv.parse_with_headers(text) == Ok((headers, rows))}")
        },
        Err(e) => println(e),
    }
}
"#;

const EXPECTED: &str = r#"Ok((["label", "value"], [["a", "1"]]))
Ok(([], []))
true
label,value
"a, b",1
c,2
true
"#;

#[test]
fn csv_headers_read_and_write_the_same_in_both_engines() {
    assert_eq!(verified("csv-headers", PROGRAM), EXPECTED);
}

const EDGES: &str = r#"use std::csv

fn show(what: string, text: string) {
    println("${what}: ${csv.parse_with_headers(text):?}")
}

fn round_trip(headers: Vec<string>, rows: Vec<Vec<string>>) {
    match csv.write_with_headers(headers, rows) {
        Ok(text) => println("${text:?} ${csv.parse_with_headers(text) == Ok((headers, rows))}"),
        Err(e) => println("error: ${e}"),
    }
}

fn main() {
    show("duplicate headers", "a,a\n1,2\n")
    show("quotes and line ends", "\"x\"\"y\",\"l1\nl2\"\n\"\"\"\",\"\r\n\"\n")
    show("quoted header", "\"a,\"\"b\"\"\",\"c\nd\"\n1,2\n")
    show("header only", "a,b\n")
    show("header only, no line end", "a,b")
    show("header of empty fields", ",\n")
    println("${csv.parse("a,a\n\"x\"\"y\",\"l1\nl2\"\n"):?}")
    println("${csv.write([["say \"hi\"", "l1\nl2"]]):?}")
    round_trip(["a", "a"], [["1", "2"]])
    round_trip(["say \"hi\"", "l1\nl2"], [["\"", "\r\n"], ["", ","]])
    round_trip(["a", "b"], [])
    round_trip(["a", "b"], [["1"]])
}
"#;

const EDGES_EXPECTED: &str = r#"duplicate headers: Ok((["a", "a"], [["1", "2"]]))
quotes and line ends: Ok((["x\"y", "l1\nl2"], [["\"", "\r\n"]]))
quoted header: Ok((["a,\"b\"", "c\nd"], [["1", "2"]]))
header only: Ok((["a", "b"], []))
header only, no line end: Ok((["a", "b"], []))
header of empty fields: Ok((["", ""], []))
Ok([["a", "a"], ["x\"y", "l1\nl2"]])
Ok("\"say \"\"hi\"\"\",\"l1\nl2\"\n")
"a,a\n1,2\n" true
"\"say \"\"hi\"\"\",\"l1\nl2\"\n\"\"\"\",\"\r\n\"\n,\",\"\n" true
"a,b\n" true
error: CSV error: found record with 1 fields, but the previous record has 2 fields
"#;

/// Duplicate headers stay as they are written, a quoted field may hold quotes and line ends, a file may have a header row
/// and nothing else, and what `write_with_headers` writes of all these reads back the same.
#[test]
fn csv_edge_cases_are_the_same_in_both_engines() {
    assert_eq!(verified("csv-edges", EDGES), EDGES_EXPECTED);
}
