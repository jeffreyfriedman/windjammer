//! The executable a compiled run executes: exactly the file its own build produced (`wj run --compiled`,
//! `--release`, `--verify`, stdin sets).
//!
//! Programs build into one shared target tree, where the final executable has a fixed path per program name: another
//! build can replace it between our build and our exec. Two steps rule that out:
//! - the `[[bin]]` of a run work directory is named after that directory (`cargo_cache::build_profile::own_bin_names`),
//!   so two programs never write one final path (dependency artifacts stay shared);
//! - while the work directory is still locked by the build, the executable moves into a directory of this run
//!   (`<workdir>/exe/<run>/<program name>`), so a later build of the same, edited source cannot replace it either.
//!   The program keeps its own name there (`env::args()[0]`).
//!
//! Moving costs no copy: cargo's final path is a hard link to `deps/`, which cargo restores on the next build.

use anyhow::{Context, Result};
use serde_json::Value;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

const RUN_LOCK: &str = ".lock";

/// A built program, ready to run. Its directory is removed when this value is dropped.
pub struct RunExe {
    exe: PathBuf,
    /// Directories the dynamic loader also searches (what `cargo run` adds).
    libraries: Vec<PathBuf>,
    lock: Option<File>,
}

impl RunExe {
    /// Take the executable out of the shared tree. The caller holds `workdir`'s lock since before the build.
    /// `None` when the build produced no single program (a wasm library).
    pub(crate) fn take(workdir: &Path, cargo_json: &str) -> Result<Option<RunExe>> {
        let Some((built, target)) = program(cargo_json) else { return Ok(None) };
        let runs = workdir.join("exe");
        remove_finished(&runs);
        fs::create_dir_all(&runs)?;
        let dir = own_dir(&runs)?;
        let lock = File::create(dir.join(RUN_LOCK))?;
        lock.lock()?;
        let name = crate::cargo_cache::build_profile::program_name(workdir, &target);
        let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let taken = fs::rename(&built, &exe).or_else(|_| fs::copy(&built, &exe).map(|_| ()));
        taken.with_context(|| format!("the built program {} is gone (removed by another process?); run again", built.display()))?;
        let _ = fs::remove_file(built.with_extension("d"));
        Ok(Some(RunExe { exe, libraries: library_dirs(&built, cargo_json), lock: Some(lock) }))
    }

    pub fn path(&self) -> &Path {
        &self.exe
    }

    /// The command that runs the program with `args`.
    pub fn command(&self, args: &[String]) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.args(args);
        // `std::subprocess::spawn("wj", ..)` in the program means this toolchain (`resolve_program` in the runtime crate)
        if let Ok(me) = std::env::current_exe() {
            cmd.env("WJ_TOOLCHAIN_EXE", me);
        }
        let var = if cfg!(windows) {
            "PATH"
        } else if cfg!(target_os = "macos") {
            "DYLD_FALLBACK_LIBRARY_PATH"
        } else {
            "LD_LIBRARY_PATH"
        };
        let mut dirs = self.libraries.clone();
        match crate::compiler_config::env_value(var) {
            Some(old) => dirs.extend(std::env::split_paths(&old)),
            // setting the variable replaces the loader's default list
            None if cfg!(target_os = "macos") => {
                dirs.extend(crate::compiler_config::env_value("HOME").map(|h| PathBuf::from(h).join("lib")));
                dirs.extend(["/usr/local/lib", "/usr/lib"].map(PathBuf::from));
            }
            None => {}
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            cmd.env(var, joined);
        }
        cmd
    }
}

impl Drop for RunExe {
    fn drop(&mut self) {
        self.lock = None; // closed first: Windows cannot remove an open file
        if let Some(dir) = self.exe.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// A new directory, which no other run has: a run's own process may hold several.
fn own_dir(runs: &Path) -> Result<PathBuf> {
    let mut n = 0u64;
    loop {
        let dir = runs.join(format!("{}-{n}", std::process::id()));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", dir.display())),
        }
    }
}

/// Remove the directories of runs that ended without doing so (killed): their lock is free.
fn remove_finished(runs: &Path) {
    let Ok(rd) = fs::read_dir(runs) else { return };
    for dir in rd.flatten().map(|e| e.path()) {
        let running = File::open(dir.join(RUN_LOCK)).is_ok_and(|f| f.try_lock().is_err());
        if !running {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// The program's executable and its cargo target name: the one built from `main.rs`, else the only one.
fn program(cargo_json: &str) -> Option<(PathBuf, String)> {
    let built: Vec<(PathBuf, String, bool)> = messages(cargo_json, "compiler-artifact")
        .filter_map(|v| {
            let exe = PathBuf::from(v["executable"].as_str()?);
            let is_main = v["target"]["src_path"].as_str().is_some_and(|p| Path::new(p).file_name().is_some_and(|f| f == "main.rs"));
            Some((exe, v["target"]["name"].as_str()?.to_string(), is_main))
        })
        .collect();
    let one = if built.len() == 1 { built.first() } else { built.iter().find(|b| b.2) };
    one.map(|(exe, name, _)| (exe.clone(), name.clone()))
}

/// The library search directories `cargo run` gives a program: what build scripts linked from, and the profile's own.
fn library_dirs(built: &Path, cargo_json: &str) -> Vec<PathBuf> {
    let profile = built.parent().unwrap_or(Path::new("."));
    let mut dirs: Vec<PathBuf> = messages(cargo_json, "build-script-executed")
        .filter_map(|v| v["linked_paths"].as_array().cloned())
        .flatten()
        .filter_map(|p| p.as_str().map(|s| PathBuf::from(s.split_once('=').map_or(s, |(_, path)| path))))
        // cargo's rule: only directories the build itself wrote
        .filter(|p| p.starts_with(profile))
        .collect();
    dirs.push(profile.join("deps"));
    dirs.push(profile.to_path_buf());
    dirs.dedup();
    dirs
}

fn messages<'a>(cargo_json: &'a str, reason: &'a str) -> impl Iterator<Item = Value> + 'a {
    cargo_json.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(move |v| v["reason"] == reason)
}
