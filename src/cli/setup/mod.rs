//! `tsmusic setup`: installs the bot with what it needs, optionally as a systemd service.
//!
//! Asks which programs to install (the missing ones are chosen already). On the first run it
//! asks whether to create the config and the secrets in `/etc/tsmusic` and fills them with
//! the server and the passwords it asks for. Then it creates the `tsmusic` user,
//! `/var/lib/tsmusic` and the binary in `/usr/local/bin`, and asks whether to run the bot as
//! a systemd service. Existing config and secrets are never overwritten. `--yes` takes the
//! defaults without asking, `--dry-run` only shows the commands, `--tools-only` installs the
//! programs and nothing else.
//!
//! - `mod.rs`: the questions and the order of the steps
//! - `plan`: what to install and how, the files setup writes, without I/O
//! - `system`: running the steps
//! - `update`: `tsmusic update`, a new release that runs its own setup

mod plan;
mod system;
pub mod update;

pub use plan::SERVICE;

use std::{
    fmt::Display,
    io::{self, IsTerminal},
    path::Path,
};

use anyhow::{Context, bail};
use cliclack::{
    confirm, input, intro, log, multiselect, note, outro, outro_cancel, password, spinner,
};
use secrecy::{ExposeSecret, SecretString};

use crate::{
    config::{ConfigLocation, TEMPLATE},
    secrets::Secrets,
};
use plan::{PackageManager, Passwords, SECRETS_TEMPLATE, Tool};
use system::Runner;

/// The flags of `tsmusic setup`, as the command line takes them.
#[derive(clap::Args, Debug, Clone, Copy)]
pub struct Options {
    /// Take the defaults without asking: install what is missing, create the files with the
    /// templates, set up the service.
    #[arg(long, short)]
    pub yes: bool,

    /// Download yt-dlp and deno again, update ffmpeg with the package manager and restart
    /// a running service.
    #[arg(long)]
    pub update: bool,

    /// Change nothing, only show the commands.
    #[arg(long)]
    pub dry_run: bool,

    /// Install only the programs, e.g. on a machine for development.
    #[arg(long)]
    pub tools_only: bool,
}

pub fn run(options: Options) -> anyhow::Result<()> {
    if !options.yes && !io::stdin().is_terminal() {
        bail!("setup asks questions and needs a terminal, use --yes to take the defaults");
    }
    intro(" tsmusic setup ")?;
    match steps(options) {
        Ok(()) => Ok(()),
        Err(err) if is_cancel(&err) => {
            outro_cancel("Cancelled, nothing else was changed.")?;
            Ok(())
        }
        Err(err) => {
            outro_cancel(format!("Setup failed: {err:#}"))?;
            // The error is already on the screen.
            bail!("setup failed")
        }
    }
}

fn steps(options: Options) -> anyhow::Result<()> {
    let mut runner = Runner::new(options.dry_run);
    if options.dry_run {
        log::info("Dry run: nothing is changed, the commands are only shown.")?;
    } else if !system::is_root() {
        bail!("setup installs packages and creates a user, run it as root: sudo tsmusic setup");
    }

    let manager = PackageManager::detect(system::in_path);
    let installed: Vec<(Tool, Option<String>)> = Tool::ALL
        .iter()
        .map(|tool| (*tool, system::installed_version(*tool)))
        .collect();
    let tools = choose_tools(&installed, options)?;
    warn_missing(&installed, &tools)?;

    let install = if options.tools_only {
        None
    } else {
        choose_install(options)?
    };

    // Before anything changes, so a config this version refuses leaves the running bot as it was.
    if install
        .as_ref()
        .is_some_and(|install| install.config.is_none())
    {
        match Path::new(plan::CONFIG_FILE).try_exists() {
            Ok(true) => step(
                &mut runner,
                format!("Checking {} with this version", plan::CONFIG_FILE),
                |_| check_config(Path::new(plan::CONFIG_FILE)),
            )?,
            Ok(false) => {}
            // A dry run without root, which cannot look into the config directory.
            Err(err) => log::warning(format!("{} is not checked: {err}", plan::CONFIG_FILE))?,
        }
    }
    install_tools(&mut runner, manager, &tools)?;
    if !options.dry_run {
        check_tools(&tools)?;
    }
    let restarted = match &install {
        Some(install) => set_up(&mut runner, install, options.update)?,
        None => false,
    };
    finish(install.as_ref(), restarted, options.dry_run)
}

/// What setup installs besides the programs, chosen before anything changes.
struct Install {
    /// The new config, `None` when there is one already.
    config: Option<String>,
    /// The new secrets, `None` when there are some already.
    secrets: Option<SecretString>,
    /// The server was asked for, so it is set in the new config.
    server_told: bool,
    /// The passwords were asked for, the empty ones are not needed.
    passwords_told: bool,
    service: bool,
}

/// The files to create and the service. `None` when the admin does not want the files.
fn choose_install(options: Options) -> anyhow::Result<Option<Install>> {
    let config_new = is_missing(plan::CONFIG_FILE);
    let secrets_new = is_missing(plan::SECRETS_FILE);
    if (config_new || secrets_new)
        && !options.yes
        && !confirm(format!(
            "Create the config and the secrets in {}?",
            plan::CONFIG_DIR
        ))
        .initial_value(true)
        .interact()?
    {
        log::info("Only the programs are installed.")?;
        return Ok(None);
    }

    let asks = !options.yes;
    let server = if config_new && asks {
        Some(ask_server()?)
    } else {
        None
    };
    let config = config_new.then(|| plan::config_file(TEMPLATE, server.as_ref()));
    if let Some(text) = &config {
        ConfigLocation::new(plan::CONFIG_FILE.into())?
            .parse(text)
            .context("the answers make a config the bot refuses")?;
    }
    let passwords = if secrets_new && asks {
        let home_channel = server.as_ref().is_some_and(|s| s.home_channel.is_some());
        ask_passwords(home_channel)?
    } else {
        Passwords::default()
    };
    let secrets = secrets_new.then(|| plan::secrets_file(SECRETS_TEMPLATE, &passwords));
    if let Some(text) = &secrets {
        Secrets::parse(text, Path::new(plan::SECRETS_FILE))
            .context("the passwords make secrets the bot refuses")?;
    }

    let service = if !system::has_systemd() {
        log::warning("systemd is not running here, the bot is installed without the service.")?;
        false
    } else {
        options.yes
            || confirm("Run the bot as a systemd service?")
                .initial_value(true)
                .interact()?
    };
    Ok(Some(Install {
        config,
        secrets: secrets.map(SecretString::from),
        server_told: server.is_some(),
        passwords_told: secrets_new && asks,
        service,
    }))
}

/// A file setup would create. One it cannot look at, in a dry run without root, counts as
/// there, so nothing is asked about it.
fn is_missing(path: &str) -> bool {
    matches!(Path::new(path).try_exists(), Ok(false))
}

fn ask_server() -> io::Result<plan::Server> {
    let address: String = input("Address of the TeamSpeak server")
        .placeholder("ts.example.com, with :port when it is not 9987")
        .validate(|text: &String| not_empty(text))
        .interact()?;
    let nickname: String = input("Nickname of the bot")
        .default_input("MusicBot")
        .validate(|text: &String| not_empty(text))
        .interact()?;
    let home_channel: String = input("Home channel: an ID or Parent/Channel")
        .placeholder("empty: the default channel of the server")
        .required(false)
        .interact()?;
    let home_channel = home_channel.trim();
    Ok(plan::Server {
        address: address.trim().to_owned(),
        nickname: nickname.trim().to_owned(),
        home_channel: (!home_channel.is_empty()).then(|| home_channel.to_owned()),
    })
}

fn not_empty(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        Err("this one is needed")
    } else {
        Ok(())
    }
}

/// Empty answers are left out of the secrets.
fn ask_passwords(home_channel: bool) -> io::Result<Passwords> {
    let ask = |prompt: &str| -> io::Result<Option<SecretString>> {
        let text = password(prompt).allow_empty().interact()?;
        Ok((!text.trim().is_empty()).then(|| SecretString::from(text)))
    };
    Ok(Passwords {
        server: ask("Password of the server (empty: none)")?,
        channel: if home_channel {
            ask("Password of the home channel (empty: none)")?
        } else {
            None
        },
    })
}

/// What `check-config` does. The service restarts with this version, which would not start
/// with a config it refuses.
fn check_config(path: &Path) -> anyhow::Result<()> {
    let location = ConfigLocation::new(path.to_path_buf())?;
    location
        .load()
        .context("nothing was changed, fix the config and run the same command again")?;
    Ok(())
}

/// The multi-select of programs, each with its version or "missing".
fn choose_tools(
    installed: &[(Tool, Option<String>)],
    options: Options,
) -> anyhow::Result<Vec<Tool>> {
    let preselected = plan::preselected(installed, options.update);
    if options.yes {
        return Ok(preselected);
    }
    let mut prompt = multiselect(
        "Which programs should be installed or updated? (space selects, enter confirms)",
    )
    .initial_values(preselected)
    .required(false);
    for (tool, version) in installed {
        let hint = match version {
            Some(version) if *tool == Tool::Ffmpeg && crate::deps::ffmpeg_too_old(version) => {
                format!(
                    "{version} installed, too old for local files (needs {}.0), {}",
                    crate::deps::MIN_FFMPEG_MAJOR,
                    tool.purpose()
                )
            }
            Some(version) => format!("{version} installed, {}", tool.purpose()),
            None => format!("missing, {}", tool.purpose()),
        };
        prompt = prompt.item(*tool, tool.name(), hint);
    }
    Ok(prompt.interact()?)
}

/// The bot checks its programs at start and refuses to run without them.
fn warn_missing(installed: &[(Tool, Option<String>)], chosen: &[Tool]) -> io::Result<()> {
    let missing: Vec<&str> = installed
        .iter()
        .filter(|(tool, version)| version.is_none() && !chosen.contains(tool))
        .map(|(tool, _)| tool.name())
        .collect();
    if !missing.is_empty() {
        log::warning(format!(
            "The bot does not start without {}, install it before starting the bot.",
            missing.join(", ")
        ))?;
    }
    Ok(())
}

/// What the bot checks at start, told now: a chosen program that does not start (e.g.
/// yt-dlp on a too old Python), or an ffmpeg too old for local files.
fn check_tools(chosen: &[Tool]) -> io::Result<()> {
    for tool in Tool::ALL {
        match system::installed_version(tool) {
            None if chosen.contains(&tool) => {
                let why = match tool {
                    Tool::YtDlp => {
                        "it needs Python 3.11 or newer, `python3 --version` shows yours".to_owned()
                    }
                    _ => format!("`{} {}` shows why", tool.name(), tool.version_flag()),
                };
                log::warning(format!(
                    "{} was installed but does not start, {why}.",
                    tool.name()
                ))?;
            }
            Some(version) if tool == Tool::Ffmpeg && crate::deps::ffmpeg_too_old(&version) => {
                log::warning(format!(
                    "ffmpeg {version} is too old: local files and the sounds of events need \
                     ffmpeg {}.0 or newer, which the packages of this system do not have.",
                    crate::deps::MIN_FFMPEG_MAJOR
                ))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn install_tools(
    runner: &mut Runner,
    manager: Option<PackageManager>,
    tools: &[Tool],
) -> anyhow::Result<()> {
    if tools.is_empty() {
        log::info("No programs to install.")?;
        return Ok(());
    }
    let packages = plan::packages(tools, system::in_path);
    if !packages.is_empty() {
        let Some(manager) = manager else {
            bail!(
                "no apt-get, dnf or pacman found, install {} yourself",
                packages
                    .iter()
                    .map(|package| package.program())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        };
        let names: Vec<&str> = packages
            .iter()
            .map(|package| manager.package_name(*package))
            .collect();
        step(
            runner,
            format!("Installing {} with {}", names.join(", "), manager.program()),
            |runner| system::install_packages(runner, manager, &packages),
        )?;
    }
    for tool in tools {
        let Some(download) = tool.download(std::env::consts::ARCH) else {
            if *tool != Tool::Ffmpeg {
                log::warning(format!(
                    "{} has no build for {}, install it yourself",
                    tool.name(),
                    std::env::consts::ARCH
                ))?;
            }
            continue;
        };
        step(
            runner,
            format!("Installing {} from GitHub", tool.name()),
            |runner| runner.install_download(*tool, &download),
        )?;
    }
    Ok(())
}

/// Returns whether the running service was restarted.
fn set_up(runner: &mut Runner, install: &Install, update: bool) -> anyhow::Result<bool> {
    let service = plan::SERVICE;
    if !system::user_exists(service) {
        step(runner, format!("Creating the user {service}"), |runner| {
            runner.run(&[
                "useradd",
                "--system",
                "--user-group",
                "--home-dir",
                plan::STATE_DIR,
                "--no-create-home",
                "--shell",
                system::nologin_shell(),
                service,
            ])
        })?;
    }
    // The group writes the config directory: `!config set` saves the config with a
    // rename, which needs the directory, not only the file.
    step(runner, "Creating the directories", |runner| {
        runner.run(&[
            "install",
            "-d",
            "-m",
            "0770",
            "-o",
            "root",
            "-g",
            service,
            plan::CONFIG_DIR,
        ])?;
        runner.run(&[
            "install",
            "-d",
            "-m",
            "0700",
            "-o",
            service,
            "-g",
            service,
            plan::STATE_DIR,
        ])
    })?;
    if let Some(config) = &install.config {
        step(runner, format!("Writing {}", plan::CONFIG_FILE), |runner| {
            runner.write_file(config, plan::CONFIG_FILE, "0640", ("root", service))
        })?;
    }
    if let Some(secrets) = &install.secrets {
        // The bot refuses a secrets file that is not its own or that others can read.
        step(
            runner,
            format!("Writing {}", plan::SECRETS_FILE),
            |runner| {
                runner.write_file(
                    secrets.expose_secret(),
                    plan::SECRETS_FILE,
                    "0600",
                    (service, service),
                )
            },
        )?;
    }
    let binary_changed = step(
        runner,
        format!("Installing the binary as {}", plan::BIN),
        system::install_binary,
    )?;
    if !install.service {
        return Ok(false);
    }
    step(runner, format!("Writing {}", plan::UNIT_FILE), |runner| {
        runner.write_file(
            &plan::unit_file(),
            plan::UNIT_FILE,
            "0644",
            ("root", "root"),
        )?;
        runner.run(&["systemctl", "daemon-reload"])
    })?;
    if (update || binary_changed) && !runner.dry_run() && system::service_active() {
        step(runner, "Restarting the service", |runner| {
            runner.run(&["systemctl", "restart", service])
        })?;
        return Ok(true);
    }
    Ok(false)
}

fn finish(install: Option<&Install>, restarted: bool, dry_run: bool) -> anyhow::Result<()> {
    if let Some(install) = install {
        note("Where the bot is", plan::locations(install.service))?;
        if !restarted {
            note("Next steps", next_steps(install))?;
        }
    }
    if restarted {
        log::success("The service runs the new version.")?;
    }
    outro(if dry_run {
        "Dry run finished, nothing was changed."
    } else {
        "Setup finished."
    })?;
    Ok(())
}

/// What is left to do by hand, numbered.
fn next_steps(install: &Install) -> String {
    let mut steps = Vec::new();
    if install.config.is_some() && !install.server_told {
        steps.push(format!(
            "Set the server in {}: address, nickname, home_channel",
            plan::CONFIG_FILE
        ));
    }
    if install.secrets.is_some() && !install.passwords_told {
        steps.push(format!("Put the passwords in {}", plan::SECRETS_FILE));
    }
    if install.service {
        steps.push(format!("sudo systemctl enable --now {}", plan::SERVICE));
        steps.push(format!(
            "journalctl -u {} -f   shows the log",
            plan::SERVICE
        ));
    } else {
        steps.push(format!("sudo -u {0} {0} run", plan::SERVICE));
    }
    steps
        .iter()
        .enumerate()
        .map(|(number, step)| format!("{}. {step}", number + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs one step with a spinner, the dry-run commands are listed under it.
fn step<T>(
    runner: &mut Runner,
    title: impl Display,
    action: impl FnOnce(&mut Runner) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let title = title.to_string();
    let progress = spinner();
    progress.start(&title);
    match action(runner) {
        Ok(result) => {
            // Cleared and logged, so the title stays also where no spinner is drawn.
            progress.clear();
            log::step(&title)?;
            let shown = runner.take_shown();
            if !shown.is_empty() {
                log::remark(
                    shown
                        .iter()
                        .map(|command| format!("$ {command}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )?;
            }
            Ok(result)
        }
        Err(err) => {
            progress.clear();
            log::error(&title)?;
            Err(err).context(title)
        }
    }
}

/// Escape or Ctrl-C in a prompt.
fn is_cancel(err: &anyhow::Error) -> bool {
    err.downcast_ref::<io::Error>()
        .is_some_and(|err| err.kind() == io::ErrorKind::Interrupted)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn check(content: &str) -> anyhow::Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, content).unwrap();
        check_config(&path)
    }

    #[test]
    fn the_template_passes_the_check() {
        check(TEMPLATE).unwrap();
    }

    #[test]
    fn a_refused_config_is_told_with_its_cause() {
        let err = format!("{:#}", check("[teamspeak]\nnick = \"DJ\"\n").unwrap_err());
        assert!(err.contains("nothing was changed"), "{err}");
        assert!(err.contains("unknown field `nick`"), "{err}");
    }
}
