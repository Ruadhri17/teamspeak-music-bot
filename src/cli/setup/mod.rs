//! `tsmusic setup`: installs the bot with what it needs, optionally as a systemd service.
//!
//! Asks which programs to install (the missing ones are chosen already). On the first run it
//! asks whether to create the config and the secrets in `/etc/tsmusic` and fills them with
//! the server and the passwords it asks for. Then it creates the `tsmusic` user,
//! `/var/lib/tsmusic` and the binary in `/usr/local/bin`, and asks whether to run the bot as
//! a systemd service, and where systemd can, whether to encrypt the secrets with systemd
//! credentials. Existing config and secrets are never overwritten. `--yes` takes the
//! defaults without asking, `--dry-run` only shows the commands, `--tools-only` installs the
//! programs and nothing else.
//!
//! - `mod.rs`: the questions and the order of the steps
//! - `plan`: what to install and how, the files setup writes, without I/O
//! - `system`: running the steps
//! - `credentials`: the secrets encrypted with systemd credentials, `tsmusic secrets edit`
//! - `update`: `tsmusic update`, a new release that runs its own setup

pub mod credentials;
mod plan;
mod system;
pub mod update;

pub use plan::{BIN, DROP_IN_FILE, SECRETS_CRED, SERVICE};

use std::{
    fmt::Display,
    io::{self, IsTerminal},
    num::NonZeroU8,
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
use plan::{Encryption, PackageManager, Passwords, SECRETS_TEMPLATE, SecretsFound, Tool};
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
    let _lock = if options.dry_run {
        log::info("Dry run: nothing is changed, the commands are only shown.")?;
        if !system::is_root() {
            log::warning(format!(
                "Without root the dry run cannot look into {}, the real run may ask and do more.",
                plan::CONFIG_DIR
            ))?;
        }
        None
    } else if system::is_root() {
        let lock = system::lock()?;
        system::remove_stale_secrets()?;
        Some(lock)
    } else {
        bail!("setup installs packages and creates a user, run it as root: sudo tsmusic setup");
    };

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
        match system::look(plan::CONFIG_FILE, options.dry_run)? {
            Some(true) => step(
                &mut runner,
                format!("Checking {} with this version", plan::CONFIG_FILE),
                |_| check_config(Path::new(plan::CONFIG_FILE)),
            )?,
            Some(false) => {}
            None => log::warning(format!("{} is not checked", plan::CONFIG_FILE))?,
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
    /// The secrets to write: new ones, or the plain ones read to encrypt them.
    secrets: Option<SecretString>,
    found: SecretsFound,
    /// The server and the passwords were asked for, not left to edit by hand.
    asked: bool,
    /// `fleet.bots` of the new config, 1 when it was not asked.
    bots: NonZeroU8,
    service: bool,
    encryption: Encryption,
}

/// The files to create, the service and the encryption. `None` when the admin does not want
/// the files.
fn choose_install(options: Options) -> anyhow::Result<Option<Install>> {
    let (asks, dry_run) = (!options.yes, options.dry_run);
    let config_new = system::look(plan::CONFIG_FILE, dry_run)? == Some(false);
    // A file a dry run cannot see counts as there, so nothing is asked about it.
    let found = SecretsFound::new(
        system::look(plan::SECRETS_FILE, dry_run)? != Some(false),
        system::look(plan::SECRETS_CRED, dry_run)? == Some(true),
        system::look(plan::DROP_IN_FILE, dry_run)? == Some(true),
    );
    match found {
        SecretsFound::Encrypted {
            ignored_plain: true,
        } => log::warning(format!(
            "{} is not read, the service reads the encrypted {}. Put its changes in with \
             `sudo tsmusic secrets edit` and remove it.",
            plan::SECRETS_FILE,
            plan::SECRETS_CRED
        ))?,
        SecretsFound::Plain {
            leftover_cred: true,
        } => log::warning(format!(
            "{} is left over from a setup that stopped half way, the service reads {}.",
            plan::SECRETS_CRED,
            plan::SECRETS_FILE
        ))?,
        _ => {}
    }
    let secrets_new = found == SecretsFound::Nothing;
    let missing: Vec<&str> = [
        (config_new, plan::CONFIG_FILE),
        (secrets_new, plan::SECRETS_FILE),
    ]
    .into_iter()
    .filter_map(|(missing, file)| missing.then_some(file))
    .collect();
    if !missing.is_empty()
        && asks
        && !confirm(format!("Create {}?", missing.join(" and ")))
            .initial_value(true)
            .interact()?
    {
        log::info("Only the programs are installed.")?;
        return Ok(None);
    }

    let server = if config_new && asks {
        Some(ask_server()?)
    } else {
        None
    };
    let config = config_new
        .then(|| new_config(server.as_ref()))
        .transpose()?;
    let passwords = if secrets_new && asks {
        let home_channel = match &server {
            Some(server) => server.home_channel.is_some(),
            None => existing_home_channel(),
        };
        ask_passwords(home_channel)?
    } else {
        Passwords::default()
    };
    let mut secrets = secrets_new.then(|| plan::secrets_file(SECRETS_TEMPLATE, &passwords));
    if let Some(text) = &secrets {
        Secrets::parse(text.expose_secret(), Path::new(plan::SECRETS_FILE))
            .context("the passwords make secrets the bot refuses")?;
    }

    let service = if system::has_systemd() {
        options.yes
            || confirm("Run the bot as a systemd service?")
                .initial_value(true)
                .interact()?
    } else {
        log::warning("systemd is not running here, the bot is installed without the service.")?;
        false
    };
    let encrypted = matches!(found, SecretsFound::Encrypted { .. });
    let can_encrypt = system::can_encrypt();
    if !can_encrypt {
        if encrypted {
            log::warning(format!(
                "The secrets stay encrypted in {}, which only the service reads.",
                plan::SECRETS_CRED
            ))?;
        } else if service {
            log::remark(format!(
                "There is no systemd-creds of systemd {} or newer, the secrets stay plain.",
                plan::MIN_SYSTEMD_CREDS
            ))?;
        }
    }
    let encryption = Encryption::choose(
        encrypted,
        can_encrypt,
        service,
        options.yes,
        |question, initial| confirm(question).initial_value(initial).interact(),
    )?;
    match (encryption, found) {
        (
            Encryption::Decrypt,
            SecretsFound::Encrypted {
                ignored_plain: true,
            },
        ) => bail!(
            "{} is there and would be replaced by the decrypted secrets, put its changes in \
             with `sudo tsmusic secrets edit` and remove it first",
            plan::SECRETS_FILE
        ),
        (Encryption::Encrypt, SecretsFound::Plain { .. }) => {
            secrets = Some(read_plain_to_encrypt(dry_run)?);
        }
        _ => {}
    }
    Ok(Some(Install {
        config,
        secrets,
        found,
        asked: asks,
        bots: server.as_ref().map_or(NonZeroU8::MIN, |server| server.bots),
        service,
        encryption,
    }))
}

/// The template with the answers, checked like the bot would.
fn new_config(server: Option<&plan::Server>) -> anyhow::Result<String> {
    let text = plan::config_file(TEMPLATE, server);
    ConfigLocation::new(plan::CONFIG_FILE.into())?
        .parse(&text)
        .context("the answers make a config the bot refuses")?;
    Ok(text)
}

/// The home channel of the existing config, to ask for its password. A config that does not
/// load is told by the check of the config before anything changes.
fn existing_home_channel() -> bool {
    ConfigLocation::new(plan::CONFIG_FILE.into())
        .and_then(|location| location.load())
        .is_ok_and(|config| config.teamspeak.home_channel.is_some())
}

/// The plain secrets read once, checked and encrypted as they were read: a file changed or
/// swapped in the meantime is never encrypted unchecked.
fn read_plain_to_encrypt(dry_run: bool) -> anyhow::Result<SecretString> {
    match system::read_regular(Path::new(plan::SECRETS_FILE)) {
        Ok(text) => {
            Secrets::parse(&text, Path::new(plan::SECRETS_FILE))
                .context("fix the secrets before encrypting them")?;
            Ok(SecretString::from(text))
        }
        Err(err) if dry_run => {
            log::warning(format!("{} is not checked: {err:#}", plan::SECRETS_FILE))?;
            Ok(SecretString::from(String::new()))
        }
        Err(err) => Err(err),
    }
}

fn ask_server() -> io::Result<plan::Server> {
    let address: String = input("Address of the TeamSpeak server")
        .placeholder("ts.example.com, with :port when it is not 9987")
        .validate(|text: &String| check_server(text, "MusicBot"))
        .interact()?;
    let given = address.clone();
    let nickname: String = input("Nickname of the bot")
        .default_input("MusicBot")
        .validate(move |text: &String| check_server(&given, text))
        .interact()?;
    let home_channel: String = input("Home channel: an ID or Parent/Channel")
        .placeholder("empty: the default channel of the server")
        .required(false)
        .interact()?;
    let home_channel = home_channel.trim();
    let bots: String = input("How many bots: more users can listen to their own music at once")
        .default_input("1")
        .validate(|text: &String| plan::parse_bots(text).map(drop))
        .interact()?;
    Ok(plan::Server {
        address: address.trim().to_owned(),
        nickname: nickname.trim().to_owned(),
        home_channel: (!home_channel.is_empty()).then(|| home_channel.to_owned()),
        bots: plan::parse_bots(&bots).map_err(io::Error::other)?,
    })
}

/// An answer the bot would refuse, told while it is asked and not after all the questions.
fn check_server(address: &str, nickname: &str) -> Result<(), String> {
    if address.trim().is_empty() || nickname.trim().is_empty() {
        return Err("this one is needed".to_owned());
    }
    let server = plan::Server {
        address: address.trim().to_owned(),
        nickname: nickname.trim().to_owned(),
        home_channel: None,
        bots: NonZeroU8::MIN,
    };
    new_config(Some(&server))
        .map(drop)
        .map_err(|err| err.root_cause().to_string())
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
        let warning = step(
            runner,
            format!("Installing {} from GitHub", tool.name()),
            |runner| runner.install_download(*tool, &download),
        )?;
        if let Some(warning) = warning {
            log::warning(warning)?;
        }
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
    write_secrets(runner, install)?;
    let binary_changed = step(
        runner,
        format!("Installing the binary as {}", plan::BIN),
        system::install_binary,
    )?;
    if !install.service {
        // Without the service the drop-in of an earlier one must not point at removed secrets.
        if install.encryption == Encryption::Decrypt
            && system::look(plan::DROP_IN_FILE, runner.dry_run())? == Some(true)
        {
            step(
                runner,
                format!("Removing {}", plan::DROP_IN_FILE),
                |runner| {
                    runner.run(&["rm", "-f", plan::DROP_IN_FILE])?;
                    runner.run(&["systemctl", "daemon-reload"])
                },
            )?;
        }
        remove_replaced_secrets(runner, install)?;
        return Ok(false);
    }
    step(runner, format!("Writing {}", plan::UNIT_FILE), |runner| {
        runner.write_file(
            &plan::unit_file(),
            plan::UNIT_FILE,
            "0644",
            ("root", "root"),
        )?;
        if install.encryption.is_encrypted() {
            runner.run(&["install", "-d", "-m", "0755", plan::DROP_IN_DIR])?;
            runner.write_file(
                &plan::drop_in_file(),
                plan::DROP_IN_FILE,
                "0644",
                ("root", "root"),
            )?;
        } else if system::look(plan::DROP_IN_FILE, runner.dry_run())? == Some(true) {
            runner.run(&["rm", "-f", plan::DROP_IN_FILE])?;
        }
        runner.run(&["systemctl", "daemon-reload"])
    })?;
    remove_replaced_secrets(runner, install)?;
    if (update || binary_changed || install.encryption.changes_files())
        && !runner.dry_run()
        && system::service_active()
    {
        step(runner, "Restarting the service", |runner| {
            runner.run(&["systemctl", "restart", service])
        })?;
        return Ok(true);
    }
    Ok(false)
}

/// The new secrets, plain or encrypted, or the existing ones encrypted or decrypted.
fn write_secrets(runner: &mut Runner, install: &Install) -> anyhow::Result<()> {
    match (&install.secrets, install.encryption) {
        (Some(secrets), Encryption::Plain) => step(
            runner,
            format!("Writing {}", plan::SECRETS_FILE),
            |runner| credentials::install_plain(runner, secrets.expose_secret()),
        ),
        (Some(secrets), Encryption::Encrypt) => step(
            runner,
            format!("Encrypting the secrets into {}", plan::SECRETS_CRED),
            |runner| {
                let plain = credentials::write_plain(runner, secrets.expose_secret())?;
                credentials::encrypt(runner, &plain)
            },
        ),
        (None, Encryption::Decrypt) => step(
            runner,
            format!(
                "Decrypting {} into {}",
                plan::SECRETS_CRED,
                plan::SECRETS_FILE
            ),
            credentials::decrypt_to_plain,
        ),
        (None, Encryption::Plain | Encryption::Kept) => Ok(()),
        (Some(_), Encryption::Kept | Encryption::Decrypt) | (None, Encryption::Encrypt) => {
            unreachable!("secrets are made or read only for a new file or for an encryption")
        }
    }
}

/// The file the service read before, only after it reads the other one, so it never
/// misses both.
fn remove_replaced_secrets(runner: &mut Runner, install: &Install) -> anyhow::Result<()> {
    let Some(replaced) = install.encryption.replaced_secrets(install.found) else {
        return Ok(());
    };
    step(runner, format!("Removing {replaced}"), |runner| {
        runner.run(&["rm", "-f", replaced])
    })
}

fn finish(install: Option<&Install>, restarted: bool, dry_run: bool) -> anyhow::Result<()> {
    if let Some(install) = install {
        note(
            "Where the bot is",
            plan::locations(install.service, install.encryption),
        )?;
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
    if install.config.is_some() && !install.asked {
        steps.push(format!(
            "Set the server in {}: address, nickname, home_channel",
            plan::CONFIG_FILE
        ));
    }
    if install.found == SecretsFound::Nothing && !install.asked {
        steps.push(format!("Put the passwords in {}", plan::SECRETS_FILE));
    }
    match (install.service, install.encryption.is_encrypted()) {
        (true, _) => {
            steps.push(format!("sudo systemctl enable --now {}", plan::SERVICE));
            steps.push(format!(
                "journalctl -u {} -f   shows the log",
                plan::SERVICE
            ));
        }
        (false, false) => steps.push(format!("sudo -u {0} {0} run", plan::SERVICE)),
        (false, true) => steps.push(
            "The secrets are encrypted and only the service reads them: run `sudo tsmusic \
             setup` again and set up the service, or decrypt them there"
                .to_owned(),
        ),
    }
    if install.bots.get() > 1 {
        steps.push(
            "Each bot gets its identity when it first joins the server, the log names it \
             (created TeamSpeak identity). Put the identities of all bots in one server group \
             with what a bot needs, from the menu of the bot in TeamSpeak once it is on the \
             server. To have every bot join once, set fleet.ready to the number of bots for a \
             while"
                .to_owned(),
        );
    }
    steps
        .into_iter()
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
pub(super) fn is_cancel(err: &anyhow::Error) -> bool {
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

    fn install(asked: bool, service: bool, encryption: Encryption) -> Install {
        Install {
            config: Some(String::new()),
            secrets: Some(SecretString::from(String::new())),
            found: SecretsFound::Nothing,
            asked,
            bots: NonZeroU8::MIN,
            service,
            encryption,
        }
    }

    #[test]
    fn with_more_bots_the_last_step_tells_how_to_find_their_identities() {
        let more = Install {
            bots: NonZeroU8::new(3).unwrap(),
            ..install(true, true, Encryption::Plain)
        };

        let steps = next_steps(&more);
        let one = next_steps(&install(true, true, Encryption::Plain));

        assert!(steps.starts_with("1. sudo systemctl enable"), "{steps}");
        assert!(steps.contains("\n3. Each bot gets its identity"), "{steps}");
        assert!(!one.contains("identity"), "{one}");
    }

    #[test]
    fn next_steps_name_the_files_only_when_nothing_was_asked() {
        let steps = next_steps(&install(false, true, Encryption::Plain));
        assert!(
            steps.starts_with("1. Set the server in /etc/tsmusic/config.toml"),
            "{steps}"
        );
        assert!(
            steps.contains("\n2. Put the passwords in /etc/tsmusic/secrets.toml"),
            "{steps}"
        );
        assert!(
            steps.contains("\n3. sudo systemctl enable --now tsmusic"),
            "{steps}"
        );
        let steps = next_steps(&install(true, true, Encryption::Plain));
        assert!(
            steps.starts_with("1. sudo systemctl enable --now tsmusic"),
            "{steps}"
        );
        assert!(
            !steps.contains("config.toml") && !steps.contains("secrets.toml"),
            "{steps}"
        );
    }

    #[test]
    fn without_the_service_the_steps_fit_the_secrets() {
        let steps = next_steps(&install(true, false, Encryption::Plain));
        assert_eq!(steps, "1. sudo -u tsmusic tsmusic run");
        let steps = next_steps(&install(true, false, Encryption::Kept));
        assert!(!steps.contains("tsmusic run"), "{steps}");
        assert!(steps.contains("only the service reads them"), "{steps}");
    }

    #[test]
    fn an_answer_the_bot_refuses_is_told_while_it_is_asked() {
        check_server("ts.example.com", "MusicBot").unwrap();
        check_server("ts.example.com", "MusicBot{id}").unwrap();
        let err = check_server("ts.example.com", "Music{bot}").unwrap_err();
        assert!(err.contains("unknown placeholder {bot}"), "{err}");
        assert!(check_server("ts.example.com", "a{id}").is_err());
        let err = check_server("ts.example.com", &"x".repeat(31)).unwrap_err();
        assert!(err.contains("teamspeak.nickname"), "{err}");
        assert!(check_server("ts.example.com", "DJ").is_err());
        assert_eq!(
            check_server(" ", "MusicBot").unwrap_err(),
            "this one is needed"
        );
        let server = plan::Server {
            address: "ts.example.com".to_owned(),
            nickname: "x".repeat(31),
            home_channel: None,
            bots: NonZeroU8::MIN,
        };
        let err = format!("{:#}", new_config(Some(&server)).unwrap_err());
        assert!(
            err.contains("the answers make a config the bot refuses"),
            "{err}"
        );
    }

    #[test]
    fn a_refused_config_is_told_with_its_cause() {
        let err = format!("{:#}", check("[teamspeak]\nnick = \"DJ\"\n").unwrap_err());
        assert!(err.contains("nothing was changed"), "{err}");
        assert!(err.contains("unknown field `nick`"), "{err}");
    }
}
