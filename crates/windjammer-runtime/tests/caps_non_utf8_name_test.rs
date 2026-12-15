//! A file whose name is not valid UTF-8 must open: no lossy conversion may sit on an open path.
#![cfg(unix)]

use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

fn scratch_file() -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("wj-non-utf8-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(OsStr::from_bytes(b"f\xff\xfe.txt"));
    std::fs::write(&file, "hello").unwrap();
    assert!(file.to_str().is_none(), "the name must not be UTF-8");
    (dir, file)
}

fn read(mut f: std::fs::File) -> String {
    let mut s = String::new();
    f.read_to_string(&mut s).unwrap();
    s
}

#[test]
fn caps_open_read_opens_a_non_utf8_name() {
    let (dir, file) = scratch_file();
    let got = windjammer_runtime::caps::open_read(&file).map(read);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.unwrap(), "hello");
}

#[test]
fn open_by_name_opens_a_non_utf8_name() {
    let (dir, file) = scratch_file();
    let got = windjammer_runtime::caps_core::grant::open_by_name(&file).map(read);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.unwrap(), "hello");
    let _: &Path = &dir;
}
