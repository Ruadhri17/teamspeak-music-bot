mod choice;
mod cookies;
mod local;
mod logged;
mod picture;
mod query;
mod twitch;

use std::{fs, path::PathBuf};

use tempfile::TempDir;

pub(super) fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::test_util::script(dir.path(), "yt-dlp", script);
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
