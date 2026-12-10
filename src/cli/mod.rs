//! Command line interface: the arguments and the commands that only run in a terminal.
//! Doc comments on fields become the `--help` text.
//!
//! - `mod.rs`: `Cli`, `Command` and `check-config`
//! - `yt_check`: `tsmusic yt-check`
//! - `setup`: `tsmusic setup`, installing the bot as a service, `tsmusic update` and
//!   `tsmusic secrets edit`
//!
//! `run` starts the bot itself and stays in `main.rs`.

pub mod setup;
pub mod yt_check;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::config::{BotNumber, ConfigLocation, DEFAULT_FILE, LogLevel};

/// The version of this build. A build of main gets `TSMUSIC_BUILD_VERSION` from CI, e.g.
/// `0.4.1-main.214+g1a2b3c4`, any other build has the version in Cargo.toml.
pub const VERSION: &str = match option_env!("TSMUSIC_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser, Debug)]
#[command(name = "tsmusic", version = VERSION, about = "TeamSpeak music bot")]
pub struct Cli {
    /// Path to the config file, /etc/tsmusic/config.toml when not given.
    #[arg(long, short, global = true)]
    pub config: Option<PathBuf>,

    /// Log level. Overrides `RUST_LOG` and `logging.level` from the config.
    #[arg(long, global = true, value_enum)]
    pub log_level: Option<LogLevel>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Connect to the server and start the bot.
    Run,

    /// Check the config file without starting the bot.
    CheckConfig,

    /// Check YouTube playback on this machine, without TeamSpeak.
    YtCheck {
        /// A YouTube link or a search phrase, quotes are optional.
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,

        /// Decode the whole track, not only the first 10 seconds.
        #[arg(long)]
        full: bool,
    },

    /// Install the bot, the programs it needs and its files, optionally as a systemd service.
    /// Run as root.
    Setup(setup::Options),

    /// Update the service to the latest release, with its programs. Run as root.
    Update(setup::update::Options),

    /// The secrets encrypted with systemd credentials by `tsmusic setup`. Run as root.
    #[command(subcommand)]
    Secrets(SecretsCommand),
}

#[derive(Subcommand, Debug)]
pub enum SecretsCommand {
    /// Decrypt the secrets into the editor, check them, encrypt them again and restart a
    /// running service.
    Edit,
}

impl Cli {
    /// `--config`, refused by the commands that work on the service of `tsmusic setup`.
    pub fn config_file(&self) -> anyhow::Result<PathBuf> {
        match (&self.command, &self.config) {
            (Command::Setup(_) | Command::Update(_) | Command::Secrets(_), Some(_)) => {
                anyhow::bail!(
                    "setup, update and secrets work on {DEFAULT_FILE}, --config is for running \
                     the bot by hand"
                )
            }
            (_, Some(path)) => Ok(path.clone()),
            (_, None) => Ok(PathBuf::from(DEFAULT_FILE)),
        }
    }
}

/// `tsmusic check-config`: reads and checks the config and the files of its bots like
/// `run`, without connecting. `tsmusic update` asks the new version this before installing it.
pub fn check_config(location: &ConfigLocation) -> anyhow::Result<()> {
    let config = location.load()?;
    println!("{} is valid", location.file_path().display());
    for bot in BotNumber::all(config.fleet.bots) {
        let location = location.for_bot(bot);
        location.load()?;
        if let Some(path) = location.own_file() {
            println!("{} is valid", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn check_config_checks_the_files_of_the_bots() {
        let dir = tempfile::tempdir().unwrap();
        let location = ConfigLocation::new(dir.path().join("config.toml")).unwrap();
        std::fs::write(location.file_path(), "[fleet]\nbots = 2\n").unwrap();
        check_config(&location).unwrap();
        let bots = dir.path().join("bots");
        std::fs::create_dir(&bots).unwrap();
        std::fs::write(bots.join("bot2.toml"), "[audio]\nbitrate = 64\n").unwrap();
        let err = check_config(&location).unwrap_err();
        assert!(err.to_string().contains("bot2.toml"), "{err:#}");
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn config_defaults_to_etc() {
        let cli = Cli::parse_from(["tsmusic", "run"]);
        assert_eq!(
            cli.config_file().unwrap(),
            PathBuf::from("/etc/tsmusic/config.toml")
        );
        assert_eq!(cli.log_level, None);
        let cli = Cli::parse_from(["tsmusic", "-c", "config.toml", "check-config"]);
        assert_eq!(cli.config_file().unwrap(), PathBuf::from("config.toml"));
    }

    #[test]
    fn the_commands_of_the_service_refuse_another_config() {
        for command in [&["setup"][..], &["update"], &["secrets", "edit"]] {
            let cli = Cli::parse_from([&["tsmusic", "-c", "config.toml"], command].concat());
            let err = cli.config_file().unwrap_err().to_string();
            assert!(err.contains("/etc/tsmusic/config.toml"), "{err}");
            let cli = Cli::parse_from([&["tsmusic"], command].concat());
            assert!(cli.config_file().is_ok());
        }
    }

    #[test]
    fn global_flags_work_after_subcommand() {
        let cli = Cli::parse_from(["tsmusic", "check-config", "-c", "/srv/bot/config.toml"]);
        assert_eq!(cli.config, Some(PathBuf::from("/srv/bot/config.toml")));
        assert!(matches!(cli.command, Command::CheckConfig));
    }

    #[test]
    fn log_level_uses_lowercase_names() {
        let cli = Cli::parse_from(["tsmusic", "--log-level", "trace", "run"]);
        assert_eq!(cli.log_level, Some(LogLevel::Trace));
        assert!(Cli::try_parse_from(["tsmusic", "--log-level", "verbose", "run"]).is_err());
    }

    #[test]
    fn yt_check_joins_the_query_words() {
        let cli = Cli::parse_from(["tsmusic", "yt-check", "daft", "punk", "--full"]);
        let Command::YtCheck { query, full } = cli.command else {
            panic!("expected yt-check");
        };
        assert_eq!(query.join(" "), "daft punk");
        assert!(full);
        assert!(Cli::try_parse_from(["tsmusic", "yt-check"]).is_err());
    }

    #[test]
    fn update_takes_a_version_and_force() {
        let cli = Cli::parse_from(["tsmusic", "update", "--version", "0.3.0", "--force"]);
        let Command::Update(setup::update::Options { version, force, .. }) = cli.command else {
            panic!("expected update");
        };
        assert_eq!(version.as_deref(), Some("0.3.0"));
        assert!(force);
        let cli = Cli::parse_from(["tsmusic", "update"]);
        assert!(matches!(
            cli.command,
            Command::Update(setup::update::Options {
                version: None,
                channel: None,
                force: false
            })
        ));
    }

    #[test]
    fn update_takes_a_channel_but_not_with_a_version() {
        let cli = Cli::parse_from(["tsmusic", "update", "--channel", "main"]);
        assert!(matches!(
            cli.command,
            Command::Update(setup::update::Options {
                channel: Some(setup::update::Channel::Main),
                ..
            })
        ));
        assert!(Cli::try_parse_from(["tsmusic", "update", "--channel", "nightly"]).is_err());
        assert!(
            Cli::try_parse_from([
                "tsmusic",
                "update",
                "--channel",
                "release",
                "--version",
                "0.3.0"
            ])
            .is_err()
        );
    }

    #[test]
    fn the_version_of_the_bot_is_still_a_top_level_flag() {
        let err = Cli::try_parse_from(["tsmusic", "--version"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayVersion);
    }

    #[test]
    fn an_unknown_subcommand_is_a_usage_error() {
        let err = Cli::try_parse_from(["tsmusic", "check-everything"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(matches!(
            Cli::parse_from(["tsmusic", "check-config"]).command,
            Command::CheckConfig
        ));
    }
}
