//! `tsmusic update`: replaces the bot of the service with a release from GitHub.
//!
//! Finds the release (the latest, `--version`, or with `--channel main` the newest build of
//! main), downloads the binary for this machine and
//! checks its SHA-256 sum and its version, lets the new binary check the config, then runs
//! the new binary's `setup --update --yes`. The new version knows what it needs itself: its
//! unit, its programs. Until then the old version keeps running, so a failed step changes
//! nothing.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use anyhow::{Context, bail};
use cliclack::{intro, log, outro, outro_cancel};

use super::{
    plan::{self, Candidate, UpdateAction, Version},
    step,
    system::{self, Runner},
};
use crate::cli::VERSION;

/// How long the restarted service gets before it must be running.
const START_GRACE: Duration = Duration::from_secs(5);

/// Clap exits with 2 on an unknown subcommand: a release older than `check-config`.
const USAGE_ERROR: i32 = 2;

/// Where `tsmusic update` takes the new version from.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// The latest release.
    Release,
    /// The newest build of the main branch.
    Main,
}

/// The flags of `tsmusic update`, as the command line takes them.
#[derive(clap::Args, Debug, Clone)]
pub struct Options {
    /// Install this release instead of the latest, e.g. 0.3.0.
    #[arg(long, conflicts_with = "channel")]
    pub version: Option<String>,

    /// Where the new version comes from: `release`, or `main` for the newest build of
    /// the main branch, which is not tested like a release. A build of main stays on main
    /// unless told otherwise.
    #[arg(long, value_enum)]
    pub channel: Option<Channel>,

    /// Install the release even when it is the running version.
    #[arg(long)]
    pub force: bool,
}

pub fn run(options: Options) -> anyhow::Result<()> {
    intro(" tsmusic update ")?;
    match steps(&options) {
        Ok(()) => Ok(()),
        Err(err) => {
            outro_cancel(format!("Update failed: {err:#}"))?;
            bail!("update failed")
        }
    }
}

fn steps(options: &Options) -> anyhow::Result<()> {
    if !system::is_root() {
        bail!(
            "update replaces {}, run it as root: sudo tsmusic update",
            plan::BIN
        );
    }
    if !Path::new(plan::UNIT_FILE).exists() {
        bail!(
            "update works on the service of `tsmusic setup`, there is no {}",
            plan::UNIT_FILE
        );
    }
    let mut runner = Runner::new(false);

    let running = Version::parse(VERSION).context("the running version cannot be read")?;
    let target = match (&options.version, options.channel) {
        (Some(version), _) => plan::release_tag(version)
            .and_then(Candidate::release)
            .with_context(|| format!("{version:?} is not a version, e.g. 0.3.0"))?,
        (None, Some(Channel::Main)) => main_build()?,
        // A build of main keeps taking builds of main, and a release once one is newer.
        (None, None) if running.is_main_build() => newer(main_build(), latest_release())?,
        (None, Some(Channel::Release) | None) => latest_release()?,
    };
    let version = &target.version;
    match plan::update_action(&running, version, options.version.is_some(), options.force) {
        UpdateAction::Install => {}
        UpdateAction::UpToDate => {
            log::success(format!("tsmusic {VERSION} is up to date."))?;
            outro("Nothing to do.")?;
            return Ok(());
        }
        UpdateAction::RunningIsNewer => {
            let newest = if target.is_main_build() {
                format!("the build of main ({version})")
            } else {
                format!("the latest release ({})", target.tag)
            };
            log::info(format!("This build ({VERSION}) is newer than {newest}."))?;
            outro("Nothing to do, --force installs it anyway, --version an older release.")?;
            return Ok(());
        }
    }
    if target.is_main_build() {
        log::warning(
            "A build of main is not tested like a release. `tsmusic update --channel release \
             --force` goes back to the latest release.",
        )?;
    }

    let download = plan::bot_download(&target.tag, std::env::consts::ARCH)
        .with_context(|| format!("there is no build for {}", std::env::consts::ARCH))?;
    let binary = step(
        &mut runner,
        format!("Downloading tsmusic {version}"),
        |runner| {
            let file = runner.download(&download)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))
                .context("cannot make the download executable")?;
            Ok(file)
        },
    )?;

    step(&mut runner, "Checking the new version", |_| {
        check_version(&binary, version)
    })?;
    if Path::new(plan::CONFIG_FILE).exists() {
        let checked = step(
            &mut runner,
            format!("Checking {} with the new version", plan::CONFIG_FILE),
            |_| check_config(&binary),
        )?;
        if !checked {
            log::warning("This release cannot check the config, watch the log after the update.")?;
        }
    }

    let was_active = system::service_active();
    outro(format!(
        "tsmusic {VERSION} -> {version}: its setup installs it and restarts the service."
    ))?;
    // The new binary runs from the work directory, which `runner` removes when dropped.
    let status = Command::new(&binary)
        .args(["setup", "--update", "--yes"])
        .stdin(Stdio::null())
        .status()
        .context("cannot start the setup of the new version")?;
    if !status.success() {
        bail!("the setup of tsmusic {version} failed, see above");
    }
    if was_active {
        thread::sleep(START_GRACE);
        if !system::service_active() {
            bail!(
                "the service does not run after the update, see: journalctl -u {} -n 50",
                plan::SERVICE
            );
        }
    }
    Ok(())
}

/// The tag of the latest release, from where `releases/latest` redirects. No API call, so
/// no rate limit and no JSON.
fn latest_tag() -> anyhow::Result<String> {
    let url = plan::latest_release_url();
    let effective = system::output(
        &[
            &system::CURL[..],
            &["-fsSIL", "-o", "/dev/null", "-w", "%{url_effective}", &url],
        ]
        .concat(),
    )?;
    plan::tag_from_release_url(&effective)
        .map(str::to_owned)
        .with_context(|| format!("no release found at {url}"))
}

/// The latest release.
fn latest_release() -> anyhow::Result<Candidate> {
    let tag = latest_tag()?;
    Candidate::release(tag).context("the latest release is not a version")
}

/// The newest build of main.
fn main_build() -> anyhow::Result<Candidate> {
    Ok(Candidate::main_build(main_build_version()?))
}

/// The newer of the build of main and the latest release. One that cannot be found is
/// left out, an error only when neither can.
fn newer(
    main: anyhow::Result<Candidate>,
    release: anyhow::Result<Candidate>,
) -> anyhow::Result<Candidate> {
    match (main, release) {
        (Ok(main), Ok(release)) if release.version > main.version => Ok(release),
        (Ok(main), _) => Ok(main),
        (Err(err), Ok(release)) => {
            log::warning(format!("No build of main found, {err:#}"))?;
            Ok(release)
        }
        (Err(err), Err(_)) => Err(err),
    }
}

/// The version of the newest build of main, from the `VERSION` file of its release.
fn main_build_version() -> anyhow::Result<Version> {
    let url = plan::main_build_version_url();
    let text = system::output(&[&system::CURL[..], &["-fsSL", &url]].concat())?;
    Version::parse(text.trim())
        .filter(Version::is_main_build)
        .with_context(|| format!("{url} does not hold a version of a build of main"))
}

/// The download is the version it claims to be: `tsmusic --version` prints `tsmusic 0.3.0`.
fn check_version(binary: &Path, expected: &Version) -> anyhow::Result<()> {
    let output = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .context("the new version does not start")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.split_whitespace().nth(1).and_then(Version::parse);
    if !output.status.success() || version.as_ref() != Some(expected) {
        bail!("the download says it is {:?}", text.trim());
    }
    Ok(())
}

/// A key renamed or removed by the new version would stop the bot after the restart.
/// Only the config: the secrets and the cookies belong to the service user, root cannot
/// pass their owner check. `false` when the release is too old to check it.
fn check_config(binary: &Path) -> anyhow::Result<bool> {
    let output = Command::new(binary)
        .args(["--config", plan::CONFIG_FILE, "check-config"])
        .stdin(Stdio::null())
        .output()
        .context("the new version does not start")?;
    if output.status.success() {
        return Ok(true);
    }
    if output.status.code() == Some(USAGE_ERROR) {
        return Ok(false);
    }
    bail!(
        "the new version does not accept the config, nothing was changed. Fix it and run the \
         update again:\n{}",
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    /// Written by `cp`, not by this process: a test running a program at the same time
    /// would inherit an open write handle and running the script would fail with ETXTBSY.
    fn binary(dir: &TempDir, body: &str) -> PathBuf {
        let source = dir.path().join("tsmusic.src");
        let path = dir.path().join("tsmusic");
        fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
        let copied = Command::new("cp").arg(&source).arg(&path).status().unwrap();
        assert!(copied.success());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn release(tag: &str) -> anyhow::Result<Candidate> {
        Ok(Candidate::release(tag.to_owned()).unwrap())
    }

    fn main(version: &str) -> anyhow::Result<Candidate> {
        Ok(Candidate::main_build(Version::parse(version).unwrap()))
    }

    #[test]
    fn a_new_version_that_refuses_the_config_stops_the_update() {
        let dir = tempfile::tempdir().unwrap();
        let err = check_config(&binary(&dir, "echo 'unknown key' >&2; exit 1")).unwrap_err();
        assert!(err.to_string().contains("unknown key"), "{err}");
        let dir = tempfile::tempdir().unwrap();
        assert!(!check_config(&binary(&dir, &format!("exit {USAGE_ERROR}"))).unwrap());
        let dir = tempfile::tempdir().unwrap();
        assert!(check_config(&binary(&dir, "exit 0")).unwrap());
    }

    #[test]
    fn a_download_of_another_version_is_refused() {
        let expected = Version::parse("0.6.0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(check_version(&binary(&dir, "echo tsmusic 0.5.0"), &expected).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(check_version(&binary(&dir, "echo tsmusic 0.6.0; exit 1"), &expected).is_err());
        let dir = tempfile::tempdir().unwrap();
        check_version(&binary(&dir, "echo tsmusic 0.6.0"), &expected).unwrap();
    }

    #[test]
    fn the_newer_of_main_and_the_release_wins() {
        let newer_release = newer(main("0.6.1-main.3"), release("v0.7.0")).unwrap();
        assert_eq!(newer_release.tag, "v0.7.0");
        let newer_main = newer(main("0.7.1-main.1"), release("v0.7.0")).unwrap();
        assert!(newer_main.is_main_build());
        let only_main = newer(main("0.6.1-main.3"), Err(anyhow::anyhow!("offline"))).unwrap();
        assert!(only_main.is_main_build());
        assert!(newer(Err(anyhow::anyhow!("a")), Err(anyhow::anyhow!("b"))).is_err());
    }
}
