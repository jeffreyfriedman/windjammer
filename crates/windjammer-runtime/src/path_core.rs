//! Path text functions of `std::path` and `std::fs` with one body for both engines: the interpreter compiles this file too (`#[path]`
//! in src/interpreter/mod.rs). They only read the text of a path and never touch the file system.

use std::path::Path;

fn text(part: Option<&std::ffi::OsStr>) -> Option<String> {
    part.map(|p| p.to_string_lossy().into_owned())
}

/// `component` under `base`; an absolute `component` replaces it
pub fn join(base: &str, component: &str) -> String {
    Path::new(base).join(component).to_string_lossy().into_owned()
}

/// What follows the last `.` of the file name
pub fn extension(path: &str) -> Option<String> {
    text(Path::new(path).extension())
}

/// The last component, unless it is `..` or a root
pub fn file_name(path: &str) -> Option<String> {
    text(Path::new(path).file_name())
}

/// The file name without its extension
pub fn file_stem(path: &str) -> Option<String> {
    text(Path::new(path).file_stem())
}

/// The path without its last component
pub fn parent(path: &str) -> Option<String> {
    text(Path::new(path).parent().map(Path::as_os_str))
}

/// Whether the path starts at a root
pub fn is_absolute(path: &str) -> bool {
    Path::new(path).is_absolute()
}

/// Whether the path starts at the working directory
pub fn is_relative(path: &str) -> bool {
    Path::new(path).is_relative()
}
