//! What the bot needs beyond its config: the programs it runs (ffmpeg, yt-dlp and deno) and
//! the cookie file. Checked at the start of `run`, by `yt-check`, by `setup` and by a reload.

use std::{
    io::{self, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::Context;
use tracing::info;

use crate::{config::Config, sources};

/// An external program the bot runs.
pub struct Program<'a> {
    name: &'static str,
    path: &'a Path,
    version_flag: &'static str,
    /// Where the path comes from, shown when the program is missing.
    origin: String,
}

/// Runs `--version` of every external program, so a missing one stops the bot at start,
/// not at the first `!play`. Returns the version each program printed.
/// deno has no config key: `yt-dlp` looks for it in `PATH`, so this checks the same place.
pub fn check_dependencies(config: &Config) -> anyhow::Result<Vec<(&'static str, String)>> {
    let yt_dlp = &config.paths.yt_dlp_path;
    program_versions(&[
        Program {
            name: "ffmpeg",
            path: &config.paths.ffmpeg_path,
            version_flag: "-version",
            origin: format!("paths.ffmpeg_path = {:?}", config.paths.ffmpeg_path),
        },
        Program {
            name: "yt-dlp",
            path: yt_dlp,
            version_flag: "--version",
            origin: format!("paths.yt_dlp_path = {yt_dlp:?}"),
        },
        Program {
            name: "deno",
            path: Path::new("deno"),
            version_flag: "--version",
            origin: "looked up in PATH, needed by yt-dlp".into(),
        },
    ])
}

/// A configured cookie file must exist and be private to the bot's user, checked at start
/// like the secrets. The bot reads it again for every run of `yt-dlp` that uses it.
pub fn check_cookies(config: &Config) -> anyhow::Result<()> {
    if let Some(path) = &config.sources.youtube.cookies_file {
        sources::cookies::check(path).context("sources.youtube.cookies_file")?;
        info!("YouTube cookies: {}", path.display());
    }
    Ok(())
}

/// An avatar that cannot be read is a mistake in the config, like a missing cookies file.
/// Whether ffmpeg can make an avatar of it shows once the bot is on the server.
pub fn check_avatar(config: &Config) -> anyhow::Result<()> {
    if let Some(path) = &config.teamspeak.avatar {
        readable_file(path).context("teamspeak.avatar")?;
    }
    Ok(())
}

/// The type is checked before the file is opened: opening a FIFO would wait for a writer.
fn readable_file(path: &Path) -> anyhow::Result<()> {
    let metadata =
        std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    anyhow::ensure!(metadata.is_file(), "{} is not a file", path.display());
    std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(())
}

/// How long a program may take to print its version. One that hangs would hold the start,
/// `yt-check` or `setup`.
const PROBE_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(10)
};

/// The version `path` prints for `flag`, from the first line of its output. `Ok(Err)`
/// when it runs but fails, `Err` when it cannot be started or does not answer in time
/// (`TimedOut`, it is killed then).
pub fn probe(path: &Path, flag: &str) -> io::Result<Result<String, ExitStatus>> {
    let mut child = Command::new(path)
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let end = Instant::now() + PROBE_TIMEOUT;
    let mut out = child.stdout.take().expect("stdout is piped");
    // Read on its own thread, a program that prints a lot would otherwise block on a full
    // pipe. The thread is left behind when a child of the program keeps the pipe open.
    let (sender, output) = mpsc::channel();
    thread::spawn(move || {
        let mut text = Vec::new();
        let _ = sender.send(out.read_to_end(&mut text).map(|_| text));
    });
    let status = wait_for(&mut child, end)?;
    if !status.success() {
        return Ok(Err(status));
    }
    let output = output
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .map_err(|_| timed_out())??;
    let stdout = String::from_utf8_lossy(&output);
    let first_line = stdout.lines().next().unwrap_or_default();
    Ok(Ok(version_number(first_line).to_owned()))
}

/// The status of `child`, killed when it has not ended by `end`.
fn wait_for(child: &mut Child, end: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= end {
            // `kill` is fine with a program that ended meanwhile. When it fails (a setuid
            // program), `wait` would block for as long as the program hangs, so it is left.
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return Err(timed_out());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("no answer in {}s", PROBE_TIMEOUT.as_secs()),
    )
}

/// The version in the first line of `--version`: the word after `version` when it has a
/// digit (`ffmpeg version n8.1.3-41-g...` gives `n8.1.3-41-g...`), otherwise the first word
/// starting with a digit (`deno 2.9.8 (stable, ...)` gives `2.9.8`). The whole line if
/// there is none.
pub fn version_number(line: &str) -> &str {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(2)
        .find(|pair| pair[0] == "version" && pair[1].contains(|c: char| c.is_ascii_digit()))
        .map(|pair| pair[1])
        .or_else(|| {
            words
                .iter()
                .copied()
                .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        })
        .unwrap_or(line.trim())
}

/// Older ffmpeg cannot read a file given as its stdin (`-fd`), which local files and the
/// sounds of events need. Streams work with any version.
pub const MIN_FFMPEG_MAJOR: u32 = 6;

/// `version` from `version_number` is below `MIN_FFMPEG_MAJOR`: `5.1.9-0+deb12u1` is,
/// `n8.1.3-41-g...` is not. A build from git (`N-...`) has no version to tell, it passes.
pub fn ffmpeg_too_old(version: &str) -> bool {
    let digits: String = version
        .strip_prefix('n')
        .unwrap_or(version)
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse::<u32>()
        .is_ok_and(|major| major < MIN_FFMPEG_MAJOR)
}

/// Lists every missing program at once, so a new setup is fixed in one go.
pub fn program_versions(programs: &[Program]) -> anyhow::Result<Vec<(&'static str, String)>> {
    let mut versions = Vec::new();
    let mut missing = Vec::new();
    for program in programs {
        match probe(program.path, program.version_flag) {
            Ok(Ok(version)) => versions.push((program.name, version)),
            Ok(Err(status)) => missing.push(format!(
                "{} exited with {status} ({})",
                program.name, program.origin
            )),
            Err(err) if err.kind() == io::ErrorKind::TimedOut => missing.push(format!(
                "{} did not answer {}: {err} ({})",
                program.name, program.version_flag, program.origin
            )),
            Err(err) => missing.push(format!(
                "{} cannot be started: {err} ({})",
                program.name, program.origin
            )),
        }
    }
    if missing.is_empty() {
        Ok(versions)
    } else {
        anyhow::bail!("missing programs:\n  {}", missing.join("\n  "))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    fn script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        crate::test_util::script(dir.path(), name, body)
    }

    fn program<'a>(name: &'static str, path: &'a Path) -> Program<'a> {
        Program {
            name,
            path,
            version_flag: "--version",
            origin: format!("{name}_path"),
        }
    }

    #[test]
    fn an_avatar_must_be_a_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        assert!(check_avatar(&config).is_ok());

        config.teamspeak.avatar = Some(dir.path().join("missing.png"));
        let err = check_avatar(&config).unwrap_err();
        assert!(
            format!("{err:#}").starts_with("teamspeak.avatar: cannot read "),
            "{err:#}"
        );

        config.teamspeak.avatar = Some(dir.path().to_owned());
        let err = check_avatar(&config).unwrap_err();
        assert!(format!("{err:#}").ends_with("is not a file"), "{err:#}");

        let fifo = dir.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        config.teamspeak.avatar = Some(fifo);
        let err = check_avatar(&config).unwrap_err();
        assert!(format!("{err:#}").ends_with("is not a file"), "{err:#}");

        let file = dir.path().join("avatar.png");
        std::fs::write(&file, b"image").unwrap();
        config.teamspeak.avatar = Some(file);
        assert!(check_avatar(&config).is_ok());
    }

    #[test]
    fn version_number_is_the_first_word_with_a_digit() {
        let cases = [
            (
                "ffmpeg version 7.1.5-0+deb13u1 Copyright (c) 2000-2026",
                "7.1.5-0+deb13u1",
            ),
            (
                "deno 2.9.8 (stable, release, x86_64-unknown-linux-gnu)",
                "2.9.8",
            ),
            ("2026.10.26", "2026.10.26"),
            (
                "ffmpeg version n8.1.3-41-ga8029b6528-20261126 Copyright (c) 2000-2026",
                "n8.1.3-41-ga8029b6528-20261126",
            ),
            ("  no version here ", "no version here"),
            ("", ""),
        ];
        for (line, version) in cases {
            assert_eq!(version_number(line), version, "{line}");
        }
    }

    #[test]
    fn ffmpeg_below_6_is_too_old() {
        for old in ["5.1.9-0+deb12u1", "4.4.2-0ubuntu0.22.04.1", "n5.1"] {
            assert!(ffmpeg_too_old(old), "{old}");
        }
        for new in [
            "6.1.1-3ubuntu5",
            "7.1.5-0+deb13u1",
            "n8.1.3-41-ga8029b6528-20261126",
            "N-112345-gabcdef",
            "10.0",
        ] {
            assert!(!ffmpeg_too_old(new), "{new}");
        }
    }

    #[test]
    fn versions_come_from_the_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = script(
            &dir,
            "ffmpeg",
            "echo 'ffmpeg version 7.1 Copyright (c) the FFmpeg developers'; echo 'built with gcc'",
        );
        let yt_dlp = script(&dir, "yt-dlp", r#"[ "$1" = --version ] && echo 2026.10.26"#);
        let versions =
            program_versions(&[program("ffmpeg", &ffmpeg), program("yt-dlp", &yt_dlp)]).unwrap();
        assert_eq!(
            versions,
            [
                ("ffmpeg", "7.1".to_owned()),
                ("yt-dlp", "2026.10.26".to_owned())
            ]
        );
    }

    #[test]
    fn every_missing_program_is_listed_with_its_origin() {
        let dir = tempfile::tempdir().unwrap();
        let ok = script(&dir, "ok", "echo 1.0");
        let failing = script(&dir, "failing", "exit 3");
        let absent = dir.path().join("absent");
        let err = program_versions(&[
            program("ok", &ok),
            program("failing", &failing),
            program("absent", &absent),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("failing exited with exit status: 3 (failing_path)"),
            "{err}"
        );
        assert!(err.contains("absent cannot be started"), "{err}");
        assert!(err.contains("(absent_path)"), "{err}");
        assert!(!err.contains("ok "), "{err}");
    }

    #[test]
    fn a_program_whose_child_keeps_its_output_open_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let forking = script(&dir, "forking", "echo 1.0; sleep 30 &");
        let started = Instant::now();
        let err = probe(&forking, "--version").unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_program_that_hangs_is_killed_and_listed() {
        let dir = tempfile::tempdir().unwrap();
        let hanging = script(&dir, "hanging", "exec sleep 30");
        let started = Instant::now();
        let err = program_versions(&[program("hanging", &hanging)])
            .unwrap_err()
            .to_string();
        assert!(started.elapsed() < Duration::from_secs(10), "{err}");
        assert!(
            err.contains("hanging did not answer --version: no answer in 2s (hanging_path)"),
            "{err}"
        );
    }
}
