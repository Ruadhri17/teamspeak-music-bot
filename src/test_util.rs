//! Helpers for the tests of several modules.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

/// An executable shell script `dir/name` that runs `body`. Written next to it and copied
/// by `cp`, not written by this process: a test running a program at the same time would
/// inherit an open write handle and running the script would fail with ETXTBSY.
pub(crate) fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let source = dir.join(format!("{name}.src"));
    let path = dir.join(name);
    fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
    let copied = Command::new("cp").arg(&source).arg(&path).status().unwrap();
    assert!(copied.success());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}
