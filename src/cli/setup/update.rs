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
    plan::{self, UpdateAction, Version},
    step,
    system::{self, Runner},
};
use crate::cli::{Channel, VERSION};

/// How long the restarted service gets before it must be running.
const START_GRACE: Duration = Duration::from_secs(5);

/// Clap exits with 2 on an unknown subcommand: a release older than `check-config`.
const USAGE_ERROR: i32 = 2;

/// The flags of `tsmusic update`.
#[derive(Debug, Clone)]
pub struct Options {
    /// A release other than the latest, `0.3.0` or `v0.3.0`.
    pub version: Option<String>,
    /// `None` = the channel of the running build: a build of main stays on main.
    pub channel: Option<Channel>,
    /// Install the release even when it is the running version.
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
    let (tag, name) = match (&options.version, options.channel) {
        (Some(version), _) => {
            let tag = plan::release_tag(version)
                .with_context(|| format!("{version:?} is not a version, e.g. 0.3.0"))?;
            let name = tag[1..].to_owned();
            (tag, name)
        }
        (None, Some(Channel::Release)) => latest_release(&mut runner)?,
        (None, Some(Channel::Main)) => main_build(&mut runner)?,
        // A build of main keeps taking builds of main, and a release once one is newer.
        (None, None) if running.is_main_build() => {
            newer(main_build(&mut runner), latest_release(&mut runner))?
        }
        (None, None) => latest_release(&mut runner)?,
    };
    let from_main = tag == plan::MAIN_BUILD_TAG;
    let target = Version::parse(&name).context("the new version cannot be read")?;
    match plan::update_action(&running, &target, options.version.is_some(), options.force) {
        UpdateAction::Install => {}
        UpdateAction::UpToDate => {
            log::success(format!("tsmusic {VERSION} is up to date."))?;
            outro("Nothing to do.")?;
            return Ok(());
        }
        UpdateAction::RunningIsNewer => {
            let newest = if from_main {
                format!("the build of main ({name})")
            } else {
                format!("the latest release ({tag})")
            };
            log::info(format!("This build ({VERSION}) is newer than {newest}."))?;
            outro("Nothing to do, --force installs it anyway, --version an older release.")?;
            return Ok(());
        }
    }
    if from_main {
        log::warning(
            "A build of main is not tested like a release. `tsmusic update --channel release \
             --force` goes back to the latest release.",
        )?;
    }

    let download = plan::bot_download(&tag, std::env::consts::ARCH)
        .with_context(|| format!("there is no build for {}", std::env::consts::ARCH))?;
    let mut binary = None;
    step(
        &mut runner,
        format!("Downloading tsmusic {name}"),
        |runner| {
            let file = runner.download(&download)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))
                .context("cannot make the download executable")?;
            binary = Some(file);
            Ok(())
        },
    )?;
    let binary = binary.expect("set by the step");

    step(&mut runner, "Checking the new version", |_| {
        check_version(&binary, &target)
    })?;
    if Path::new(plan::CONFIG_FILE).exists() {
        let mut checked = true;
        step(
            &mut runner,
            format!("Checking {} with the new version", plan::CONFIG_FILE),
            |_| {
                checked = check_config(&binary)?;
                Ok(())
            },
        )?;
        if !checked {
            log::warning("This release cannot check the config, watch the log after the update.")?;
        }
    }

    let was_active = system::service_active();
    outro(format!(
        "tsmusic {VERSION} -> {name}: its setup installs it and restarts the service."
    ))?;
    // The new binary runs from the work directory, which `runner` removes when dropped.
    let status = Command::new(&binary)
        .args(["setup", "--update", "--yes"])
        .stdin(Stdio::null())
        .status()
        .context("cannot start the setup of the new version")?;
    if !status.success() {
        bail!("the setup of tsmusic {name} failed, see above");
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
fn latest_tag(runner: &mut Runner) -> anyhow::Result<String> {
    let url = plan::latest_release_url();
    let effective = runner.output(&[
        "curl",
        "-fsSIL",
        "--proto",
        "=https",
        "--retry",
        "2",
        "-o",
        "/dev/null",
        "-w",
        "%{url_effective}",
        &url,
    ])?;
    plan::tag_from_release_url(&effective)
        .map(str::to_owned)
        .with_context(|| format!("no release found at {url}"))
}

/// The tag and version of the latest release.
fn latest_release(runner: &mut Runner) -> anyhow::Result<(String, String)> {
    let tag = latest_tag(runner)?;
    let name = tag[1..].to_owned();
    Ok((tag, name))
}

/// The tag and version of the newest build of main.
fn main_build(runner: &mut Runner) -> anyhow::Result<(String, String)> {
    Ok((plan::MAIN_BUILD_TAG.to_owned(), main_build_version(runner)?))
}

/// The newer of the build of main and the latest release. One that cannot be found is
/// left out, an error only when neither can.
fn newer(
    main: anyhow::Result<(String, String)>,
    release: anyhow::Result<(String, String)>,
) -> anyhow::Result<(String, String)> {
    let version = |found: &(String, String)| Version::parse(&found.1);
    match (main, release) {
        (Ok(main), Ok(release)) if version(&release) > version(&main) => Ok(release),
        (Ok(main), _) => Ok(main),
        (Err(err), Ok(release)) => {
            log::warning(format!("No build of main found, {err:#}"))?;
            Ok(release)
        }
        (Err(err), Err(_)) => Err(err),
    }
}

/// The version of the newest build of main, from the `VERSION` file of its release.
fn main_build_version(runner: &mut Runner) -> anyhow::Result<String> {
    let url = plan::main_build_version_url();
    let text = runner.output(&["curl", "-fsSL", "--proto", "=https", "--retry", "2", &url])?;
    let version = text.trim();
    Version::parse(version)
        .filter(Version::is_main_build)
        .with_context(|| format!("{url} does not hold a version of a build of main"))?;
    Ok(version.to_owned())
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
