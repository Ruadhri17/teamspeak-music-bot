//! `tsmusic yt-check`: the whole way from a phrase or link to decoded audio, without TeamSpeak.
//!
//! Each set of YouTube clients is tested on its own, without the fallback the bot uses,
//! so a broken path shows up even when the other one still plays.

use std::{
    ffi::{OsStr, OsString},
    io,
    num::NonZeroUsize,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use clap::ValueEnum;
use tokio::signal::unix::{SignalKind, signal};

use crate::{
    audio::{Decoder, FRAME_DURATION},
    cli::setup::{BIN, DROP_IN_FILE, SECRETS_CRED, SERVICE},
    config::{
        Config, ConfigError, ConfigLocation, DEFAULT_FILE, LogLevel, PathsConfig, YoutubeConfig,
    },
    deps::{check_cookies, check_dependencies},
    logging,
    process::Stopper,
    secrets::{CREDENTIAL_NAME, Proxy, Secrets, SecretsError},
    sources::{
        Location, QueryType, SearchKind, parse_query,
        youtube::{self, Clients, Prefetched, VideoId},
    },
};

/// Enough to see that audio flows, short enough to check both paths quickly.
const SAMPLE_LENGTH: Duration = Duration::from_secs(10);

pub async fn run(
    location: &ConfigLocation,
    log_level: Option<LogLevel>,
    query: &str,
    full: bool,
) -> anyhow::Result<()> {
    let again = Again {
        config: location.file_path(),
        log_level,
        query,
        full,
    };
    // The bot's user may change the config and so the programs it names, root must not
    // run them. Root runs the check again as the bot's user instead.
    if rustix::process::geteuid().is_root() {
        return again.as_the_bot().await;
    }
    let mut config = match location.load() {
        Err(ConfigError::NoAccess { path }) => bail!(
            "cannot read {}, run the check as root, it then runs as the bot's user:\n  {}",
            path.display(),
            again.command("sudo tsmusic")
        ),
        config => config?,
    };
    // `warn` and up by default, so the yt-dlp errors show up between the results.
    logging::init(log_level.or(Some(LogLevel::Warn)), config.logging.level);
    // Only the proxy is used, the passwords of TeamSpeak are not needed here.
    let secrets = match Secrets::load(&config.paths.secrets_file) {
        Err(SecretsError::Encrypted(_)) => bail!(
            "the secrets are encrypted for the service, run the check as root, it then runs \
             as the bot's user with them:\n  {}",
            again.command("sudo tsmusic")
        ),
        secrets => secrets?,
    };
    let versions = check_dependencies(&config)?;
    println!("dependencies");
    for (name, version) in versions {
        println!("  {name:<7} {version}");
    }
    check_cookies(&config)?;
    config.sources.youtube.proxy = secrets.youtube.proxy;
    println!("\nnetwork");
    let proxy = proxy_line(config.sources.youtube.proxy.as_ref(), |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    });
    println!("  proxy   {proxy}");
    check(&config, query, full).await
}

/// Exit codes from this one up are systemd's own, the check did not run.
const SYSTEMD_EXIT_CODES: i32 = 200;

/// The same check once more, as the bot's user through systemd, with the secrets the
/// service gets, also encrypted ones. Only root can ask systemd to.
struct Again<'a> {
    config: &'a Path,
    log_level: Option<LogLevel>,
    query: &'a str,
    full: bool,
}

/// How the check run again ended, see `Again::ended`.
#[derive(Debug, PartialEq)]
enum Ended {
    Passed,
    /// The check failed and has told why, its exit code is passed on.
    Failed(i32),
    /// systemd did not run it, or it was killed.
    NotRun,
}

impl Again<'_> {
    /// Runs the check through systemd and ends with its exit code. The unit stops with
    /// this process on Ctrl-C or SIGTERM, otherwise it would go on in the background.
    async fn as_the_bot(&self) -> anyhow::Result<()> {
        if std::env::current_exe().is_ok_and(|exe| exe != Path::new(BIN)) {
            eprintln!("the check runs {BIN}, the bot the service starts");
        }
        let encrypted =
            Path::new(SECRETS_CRED).try_exists()? && Path::new(DROP_IN_FILE).try_exists()?;
        let unit = format!("tsmusic-yt-check-{}.service", std::process::id());
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut child = match tokio::process::Command::new("systemd-run")
            .args(self.systemd_run_args(&unit, encrypted))
            .spawn()
        {
            Err(err) if err.kind() == io::ErrorKind::NotFound => bail!(
                "systemd-run is missing, run the check as the bot's user:\n  {}",
                self.command(&format!("sudo -u {SERVICE} tsmusic"))
            ),
            child => child.context("cannot run systemd-run")?,
        };
        let status = tokio::select! {
            status = child.wait() => status.context("cannot run systemd-run")?,
            _ = interrupt.recv() => stop(&unit, 130).await,
            _ = terminate.recv() => stop(&unit, 143).await,
        };
        match Self::ended(status.code()) {
            Ended::Passed => Ok(()),
            Ended::Failed(code) => std::process::exit(code),
            Ended::NotRun => {
                bail!("systemd did not run the check ({status}), see: journalctl -u {unit}")
            }
        }
    }

    fn ended(code: Option<i32>) -> Ended {
        match code {
            Some(0) => Ended::Passed,
            Some(code) if (1..SYSTEMD_EXIT_CODES).contains(&code) => Ended::Failed(code),
            _ => Ended::NotRun,
        }
    }

    /// `--pipe` hands over the terminal, `--collect` leaves no failed unit behind. The
    /// sandbox of the service that decides which files the bot reaches comes along.
    fn systemd_run_args(&self, unit: &str, encrypted: bool) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["--pipe", "--wait", "--quiet", "--collect", "--unit"]
            .map(OsString::from)
            .into();
        args.push(unit.into());
        let mut properties = vec![
            format!("User={SERVICE}"),
            "ProtectHome=yes".to_owned(),
            "PrivateTmp=yes".to_owned(),
        ];
        if encrypted {
            properties.push(format!(
                "LoadCredentialEncrypted={CREDENTIAL_NAME}:{SECRETS_CRED}"
            ));
        }
        for property in properties {
            args.push("-p".into());
            args.push(property.into());
        }
        args.push(BIN.into());
        // systemd expands `$NAME` in the command line, `$$` is a plain `$`.
        args.extend(self.yt_check_args().iter().map(|arg| dollars_doubled(arg)));
        args
    }

    /// The command to run the check by hand, `program` being how to start tsmusic.
    fn command(&self, program: &str) -> String {
        let mut args = self.yt_check_args();
        if self.config == Path::new(DEFAULT_FILE) {
            args.drain(..2);
        }
        let mut command = program.to_owned();
        for arg in &args {
            command.push(' ');
            command.push_str(&shell_word(&arg.to_string_lossy()));
        }
        command
    }

    /// The query comes after `--`, so one that starts with `-` is not taken for an option.
    fn yt_check_args(&self) -> Vec<OsString> {
        let mut args = vec!["--config".into(), self.config.into()];
        if let Some(level) = self.log_level
            && let Some(name) = level.to_possible_value()
        {
            args.push("--log-level".into());
            args.push(name.get_name().into());
        }
        args.push("yt-check".into());
        if self.full {
            args.push("--full".into());
        }
        args.push("--".into());
        args.push(self.query.into());
        args
    }
}

/// Stops the unit of the check and ends this process with `code`.
async fn stop(unit: &str, code: i32) -> ! {
    // 5: the unit is already gone.
    let stopped = tokio::process::Command::new("systemctl")
        .args(["stop", unit])
        .status()
        .await;
    if !stopped.is_ok_and(|status| matches!(status.code(), Some(0 | 5))) {
        eprintln!("could not stop the check, stop it with: systemctl stop {unit}");
    }
    std::process::exit(code)
}

fn dollars_doubled(arg: &OsStr) -> OsString {
    let mut doubled = Vec::with_capacity(arg.len());
    for &byte in arg.as_bytes() {
        if byte == b'$' {
            doubled.push(b'$');
        }
        doubled.push(byte);
    }
    OsString::from_vec(doubled)
}

/// `text` as it is when the shell takes it as one word, otherwise quoted.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._:=@%+-".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// What `yt-dlp` goes through. Without a proxy in `secrets.toml` it still takes one from
/// its environment, which it inherits, so those are named. Only the names: a value may
/// carry a password.
fn proxy_line(proxy: Option<&Proxy>, is_set: impl Fn(&str) -> bool) -> String {
    if let Some(proxy) = proxy {
        return proxy.redacted().to_owned();
    }
    let inherited: Vec<&str> = INHERITED_PROXY_VARIABLES
        .into_iter()
        .filter(|name| is_set(name))
        .collect();
    if inherited.is_empty() {
        "none, a direct connection".to_owned()
    } else {
        format!(
            "none in secrets.toml, yt-dlp takes {} from the environment",
            inherited.join(", ")
        )
    }
}

/// Where `yt-dlp` (Python's `urllib`) looks for a proxy in its environment.
const INHERITED_PROXY_VARIABLES: [&str; 6] = [
    "all_proxy",
    "ALL_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "http_proxy",
    "HTTP_PROXY",
];

async fn check(config: &Config, query: &str, full: bool) -> anyhow::Result<()> {
    let query = parse_query(query.trim());
    println!("\nquery");
    match &query {
        QueryType::Link(url) => println!("  link    {url}"),
        QueryType::Phrase(phrase) => println!("  phrase  {phrase:?}"),
    }

    let youtube = &config.sources.youtube;
    let paths = paths(youtube);
    let preferred = paths[0].0.clone();
    let has_fallback = paths.len() > 1;
    let mut working = Vec::new();
    for (label, clients) in paths {
        println!("\nclients {label}");
        match check_path(config, &query, clients, full).await {
            Ok(()) => working.push(label),
            Err(err) => println!("  FAILED  {err:#}"),
        }
    }

    println!();
    match working.first() {
        None => anyhow::bail!("no path played this video, see the errors above"),
        Some(first) if working.len() > 1 => {
            println!("OK: both paths work, the bot uses {first} first")
        }
        Some(only) if !has_fallback => println!("OK with {only}"),
        Some(only) if *only == preferred => {
            println!("OK only with {only}, the bot tries it first, the fallback fails")
        }
        Some(only) => println!("OK only with {only}, the bot falls back to it after a failure"),
    }
    Ok(())
}

/// The paths the bot can take: the configured clients first, then the yt-dlp defaults,
/// which are the only ones that use the cookies.
fn paths(youtube: &YoutubeConfig) -> Vec<(String, Clients)> {
    let label = if youtube.cookies_file.is_some() {
        "yt-dlp defaults with cookies"
    } else {
        "yt-dlp defaults"
    };
    let defaults = (label.to_owned(), Clients::Default);
    if youtube.player_clients.is_empty() {
        vec![defaults]
    } else {
        vec![
            (youtube.player_clients.join(","), Clients::Preferred),
            defaults,
        ]
    }
}

async fn check_path(
    config: &Config,
    query: &QueryType,
    clients: Clients,
    full: bool,
) -> anyhow::Result<()> {
    let youtube = config.sources.youtube.clone();
    let paths = config.paths.clone();
    let start = Instant::now();
    // Only the first video is played, so a playlist is not listed further.
    let found = youtube::resolve_with(
        &paths.yt_dlp_path,
        &youtube,
        query,
        SearchKind::Track,
        NonZeroUsize::MIN,
        clients,
    )
    .await?;
    if let Some(playlist) = &found.playlist {
        let total = playlist
            .total
            .map_or_else(|| "?".to_owned(), |total| total.to_string());
        println!(
            "  list    {:?}, {total} videos, checking the first",
            playlist.title
        );
    }
    let track = found
        .tracks
        .into_iter()
        .next()
        .expect("parse_output never returns an empty list");
    let Location::Youtube { id, prefetched } = track.location else {
        anyhow::bail!("the lookup did not give a YouTube video");
    };
    println!(
        "  lookup  {} {:?}  {:.1}s",
        id.url(),
        track.title,
        start.elapsed().as_secs_f64()
    );

    let limit = (!full).then_some(SAMPLE_LENGTH);
    // The decoder and the yt-dlp stream block, so they get their own thread.
    if let Some(prefetched) = prefetched {
        let (paths, youtube, id) = (paths.clone(), youtube.clone(), id.clone());
        let from_lookup = tokio::task::spawn_blocking(move || {
            decode(
                &paths,
                &youtube,
                &id,
                clients,
                Some(&prefetched),
                Some(SAMPLE_LENGTH),
            )
        })
        .await?;
        match from_lookup {
            Ok(decoded) => println!(
                "  stream  from the lookup, first audio after {:.1}s",
                decoded.first_audio.as_secs_f64()
            ),
            Err(err) => println!("  stream  from the lookup FAILED  {err:#}"),
        }
    }
    let decoded =
        tokio::task::spawn_blocking(move || decode(&paths, &youtube, &id, clients, None, limit))
            .await??;
    println!(
        "  stream  first audio after {:.1}s, decoded {:.1}s of audio in {:.1}s",
        decoded.first_audio.as_secs_f64(),
        decoded.audio.as_secs_f64(),
        decoded.took.as_secs_f64()
    );
    Ok(())
}

struct Decoded {
    first_audio: Duration,
    audio: Duration,
    took: Duration,
}

/// Streams the video through the same `Decoder` the bot uses, up to `limit` of audio,
/// from `prefetched` when given, like the bot after a lookup.
/// Ends `yt-dlp` and waits for it before returning: the program exits right after, which
/// would leave the process and its copy of the cookies behind.
fn decode(
    paths: &PathsConfig,
    youtube: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    prefetched: Option<&Prefetched>,
    limit: Option<Duration>,
) -> anyhow::Result<Decoded> {
    let start = Instant::now();
    let stop = Stopper::new();
    let input = youtube::open_with(&paths.yt_dlp_path, youtube, id, clients, prefetched, &stop)?;
    let mut decoder = Decoder::spawn(&paths.ffmpeg_path, input)?;
    let decoded = read(&mut decoder, start, limit);
    stop.stop();
    decoder.close();
    decoded
}

fn read(decoder: &mut Decoder, start: Instant, limit: Option<Duration>) -> anyhow::Result<Decoded> {
    let mut first_audio = None;
    let mut audio = Duration::ZERO;

    while limit.is_none_or(|limit| audio < limit) {
        if decoder.read_frame()?.is_none() {
            // Only at the real end: `finish` waits for ffmpeg, which runs on after a stop.
            // `AudioError` already puts its source in the message, `{:#}` would repeat it.
            decoder.finish().map_err(|err| anyhow::anyhow!("{err}"))?;
            break;
        }
        first_audio.get_or_insert_with(|| start.elapsed());
        audio += FRAME_DURATION;
    }

    Ok(Decoded {
        first_audio: first_audio.unwrap_or_default(),
        audio,
        took: start.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::Path};

    use secrecy::SecretString;

    use clap::Parser;

    use super::{Again, Ended, proxy_line};
    use crate::{
        cli::{Cli, Command},
        config::LogLevel,
        secrets::{Proxy, Secret},
    };

    fn again<'a>(config: &'a str, query: &'a str) -> Again<'a> {
        Again {
            config: Path::new(config),
            log_level: None,
            query,
            full: false,
        }
    }

    #[test]
    fn as_root_the_check_runs_again_as_the_bot_with_the_credential() {
        let mut again = again("/etc/tsmusic/config.toml", "-it's a song");
        again.log_level = Some(LogLevel::Debug);
        again.full = true;

        let args = again.systemd_run_args("tsmusic-yt-check-7.service", true);

        assert_eq!(
            args,
            [
                "--pipe",
                "--wait",
                "--quiet",
                "--collect",
                "--unit",
                "tsmusic-yt-check-7.service",
                "-p",
                "User=tsmusic",
                "-p",
                "ProtectHome=yes",
                "-p",
                "PrivateTmp=yes",
                "-p",
                "LoadCredentialEncrypted=secrets:/etc/tsmusic/secrets.cred",
                "/usr/local/bin/tsmusic",
                "--config",
                "/etc/tsmusic/config.toml",
                "--log-level",
                "debug",
                "yt-check",
                "--full",
                "--",
                "-it's a song",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn plain_secrets_need_no_credential() {
        let args = again("/etc/tsmusic/config.toml", "x").systemd_run_args("unit", false);

        assert!(
            !args
                .iter()
                .any(|arg| arg.to_string_lossy().contains("Credential"))
        );
        assert!(args.contains(&OsString::from("User=tsmusic")));
    }

    #[test]
    fn systemd_keeps_the_dollars_of_the_query() {
        let again = again("/srv/$bot/config.toml", "$uicideboy$ ${HOME}");

        let args = again.systemd_run_args("unit", false);

        assert!(args.contains(&OsString::from("$$uicideboy$$ $${HOME}")));
        assert!(args.contains(&OsString::from("/srv/$$bot/config.toml")));
    }

    #[test]
    fn the_check_run_again_reads_its_arguments_back() {
        let mut again = again("/etc/tsmusic/config.toml", "-it's a song");
        again.log_level = Some(LogLevel::Debug);
        again.full = true;
        let args = std::iter::once(OsString::from("tsmusic")).chain(again.yt_check_args());

        let cli = Cli::try_parse_from(args).unwrap();

        assert_eq!(
            cli.config_file().unwrap(),
            Path::new("/etc/tsmusic/config.toml")
        );
        assert_eq!(cli.log_level, Some(LogLevel::Debug));
        let Command::YtCheck { query, full } = cli.command else {
            panic!("expected yt-check");
        };
        assert_eq!(query, ["-it's a song"]);
        assert!(full);
    }

    #[test]
    fn the_check_by_hand_names_only_the_options_it_was_given() {
        let mut again = again("/etc/tsmusic/config.toml", "it's a song");
        assert_eq!(
            again.command("sudo tsmusic"),
            "sudo tsmusic yt-check -- 'it'\\''s a song'"
        );

        again.config = Path::new("/srv/my bot/config.toml");
        again.log_level = Some(LogLevel::Trace);
        again.full = true;
        again.query = "x";
        assert_eq!(
            again.command("sudo -u tsmusic tsmusic"),
            "sudo -u tsmusic tsmusic --config '/srv/my bot/config.toml' --log-level trace \
             yt-check --full -- x"
        );
    }

    #[test]
    fn only_codes_of_the_check_are_passed_on() {
        assert_eq!(Again::ended(Some(0)), Ended::Passed);
        assert_eq!(Again::ended(Some(1)), Ended::Failed(1));
        assert_eq!(Again::ended(Some(2)), Ended::Failed(2));
        assert_eq!(Again::ended(Some(243)), Ended::NotRun);
        assert_eq!(Again::ended(Some(255)), Ended::NotRun);
        assert_eq!(Again::ended(None), Ended::NotRun);
    }

    #[test]
    fn the_proxy_line_names_an_inherited_proxy() {
        let none = |_: &str| false;
        assert_eq!(proxy_line(None, none), "none, a direct connection");
        assert_eq!(
            proxy_line(None, |name| name == "https_proxy" || name == "ALL_PROXY"),
            "none in secrets.toml, yt-dlp takes ALL_PROXY, https_proxy from the environment"
        );
        let url = SecretString::from("socks5h://bot:pw@127.0.0.1:1080");
        let proxy = Proxy::try_from(Secret::try_from(url).unwrap()).unwrap();
        assert_eq!(
            proxy_line(Some(&proxy), |_| true),
            "socks5h://127.0.0.1:1080"
        );
    }
}
