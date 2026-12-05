//! `tsmusic yt-check`: the whole way from a phrase or link to decoded audio, without TeamSpeak.
//!
//! Each set of YouTube clients is tested on its own, without the fallback the bot uses,
//! so a broken path shows up even when the other one still plays.

use std::{
    num::NonZeroUsize,
    time::{Duration, Instant},
};

use crate::{
    audio::{Decoder, FRAME_DURATION},
    config::{Config, ConfigLocation, LogLevel, PathsConfig, YoutubeConfig},
    deps::{check_cookies, check_dependencies},
    logging,
    process::Stopper,
    secrets::{Proxy, Secrets},
    sources::{
        Location, QueryType, SearchKind, parse_query,
        youtube::{self, Clients, VideoId},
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
    let mut config = location.load()?;
    // `warn` and up by default, so the yt-dlp errors show up between the results.
    logging::init(log_level.or(Some(LogLevel::Warn)), config.logging.level);
    let versions = check_dependencies(&config)?;
    println!("dependencies");
    for (name, version) in versions {
        println!("  {name:<7} {version}");
    }
    check_cookies(&config)?;
    // Only the proxy is used, the passwords of TeamSpeak are not needed here.
    let secrets = Secrets::load(&config.paths.secrets_file)?;
    config.sources.youtube.proxy = secrets.youtube.proxy;
    println!("\nnetwork");
    let proxy = proxy_line(config.sources.youtube.proxy.as_ref(), |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    });
    println!("  proxy   {proxy}");
    check(&config, query, full).await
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
    let start = Instant::now();
    // Only the first video is played, so a playlist is not listed further.
    let found = youtube::resolve_with(
        &config.paths.yt_dlp_path,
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
    let Location::Youtube(id) = track.location else {
        anyhow::bail!("the lookup did not give a YouTube video");
    };
    println!(
        "  lookup  {} {:?}  {:.1}s",
        id.url(),
        track.title,
        start.elapsed().as_secs_f64()
    );

    let paths = config.paths.clone();
    let limit = (!full).then_some(SAMPLE_LENGTH);
    // The decoder and the yt-dlp stream block, so they get their own thread.
    let decoded =
        tokio::task::spawn_blocking(move || decode(&paths, &youtube, &id, clients, limit))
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

/// Streams the video through the same `Decoder` the bot uses, up to `limit` of audio.
/// Ends `yt-dlp` and waits for it before returning: the program exits right after, which
/// would leave the process and its copy of the cookies behind.
fn decode(
    paths: &PathsConfig,
    youtube: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    limit: Option<Duration>,
) -> anyhow::Result<Decoded> {
    let start = Instant::now();
    let stop = Stopper::new();
    let input = youtube::open_with(&paths.yt_dlp_path, youtube, id, clients, &stop)?;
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
    use secrecy::SecretString;

    use super::proxy_line;
    use crate::secrets::{Proxy, Secret};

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
