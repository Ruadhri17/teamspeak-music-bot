mod cookies;
mod local;
mod query;
mod soundcloud;
mod twitch;

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use tempfile::TempDir;

pub(super) fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("yt-dlp");
    let source = dir.path().join("yt-dlp.src");
    fs::write(&source, format!("#!/bin/sh\n{script}\n")).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(&path)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, path)
}

pub(super) fn logged(body: &str) -> String {
    format!(r#"d="$(dirname "$0")"; echo "$*" >> "$d/runs"; run=$(wc -l < "$d/runs"); {body}"#)
}

pub(super) fn runs(dir: &TempDir) -> Vec<String> {
    fs::read_to_string(dir.path().join("runs"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}
