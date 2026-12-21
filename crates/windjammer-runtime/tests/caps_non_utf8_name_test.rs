//! A file whose name is not valid UTF-8 must open: no lossy conversion may sit on an open path.

use std::ffi::OsString;
use std::io::Read;

/// A file name that is not valid Unicode: stray bytes on Unix, an unpaired surrogate in UTF-16 on Windows.
#[cfg(unix)]
fn odd_name() -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(b"f\xff\xfe.txt".to_vec())
}

#[cfg(windows)]
fn odd_name() -> OsString {
    std::os::windows::ffi::OsStringExt::from_wide(&[
        b'f' as u16,
        0xD800,
        b'.' as u16,
        b't' as u16,
        b'x' as u16,
        b't' as u16,
    ])
}

/// `None` where the file system itself refuses a non-UTF-8 name (macOS APFS and HFS+ fail with EILSEQ); Linux file systems accept any
/// bytes and NTFS any UTF-16 units, so there a creation failure is a real failure and the test runs for real.
fn scratch_file(test: &str) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    // one directory per test: tests run in parallel and each removes its own directory when done
    let dir = std::env::temp_dir().join(format!("wj-non-utf8-{}-{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(odd_name());
    if let Err(e) = std::fs::write(&file, "hello") {
        assert!(
            cfg!(target_os = "macos"),
            "creating a non-UTF-8 name failed: {e}"
        );
        eprintln!(
            "skipped: this file system refuses non-UTF-8 names ({e}); the Linux run is the gate"
        );
        let _ = std::fs::remove_dir_all(&dir);
        return None;
    }
    assert!(file.to_str().is_none(), "the name must not be UTF-8");
    Some((dir, file))
}

fn read(mut f: std::fs::File) -> String {
    let mut s = String::new();
    f.read_to_string(&mut s).unwrap();
    s
}

#[test]
fn caps_open_read_opens_a_non_utf8_name() {
    let Some((dir, file)) = scratch_file("caps_open_read") else {
        return;
    };
    let got = windjammer_runtime::caps::open_read(&file).map(read);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.unwrap(), "hello");
}

#[test]
fn open_by_name_opens_a_non_utf8_name() {
    let Some((dir, file)) = scratch_file("open_by_name") else {
        return;
    };
    let got = windjammer_runtime::caps_core::grant::open_by_name(&file).map(read);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.unwrap(), "hello");
}

#[test]
fn granted_open_read_opens_a_non_utf8_name() {
    let Some((dir, file)) = scratch_file("granted_open_read") else {
        return;
    };
    let grant = windjammer_runtime::caps_core::grant::Grant::local_profile(&dir);
    let got = grant.open_read(&file).map(read);
    let _ = std::fs::remove_dir_all(&dir);
    match got {
        Ok(text) => assert_eq!(text, "hello"),
        Err(e) => panic!("the granted open of a non-UTF-8 name failed: {e:?}"),
    }
}
