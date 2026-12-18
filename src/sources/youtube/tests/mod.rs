mod cookies;
mod link;
mod live;
mod lookup;
mod output;
mod parts;
mod prefetched;
mod proxy;
mod search;
mod stream;

use std::{io::Read, num::NonZeroUsize, path::Path, time::Duration};

use secrecy::SecretString;

use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    secrets::{Proxy, Secret},
    sources::{
        Found, Location, TrackRef,
        youtube::{
            VideoId, YoutubeError, open,
            output::{Live, parse},
        },
    },
};

const BOT_CHECK: &str =
    "echo \"ERROR: [youtube] x: Sign in to confirm you\u{2019}re not a bot\" >&2; exit 1";

const LIMIT: NonZeroUsize = NonZeroUsize::new(100).unwrap();

fn config() -> YoutubeConfig {
    YoutubeConfig::default()
}

const VIDEO_JSON: &str = r#"{
    "_type": "video",
    "id": "5NV6Rdv1a3I",
    "title": "Daft Punk - Get Lucky",
    "duration": 249,
    "channel": "Daft Punk",
    "live_status": "not_live"
}"#;

fn track(id: &str, title: &str) -> TrackRef {
    let id: VideoId = id.parse().unwrap();
    TrackRef {
        picture: Some(id.picture()),
        location: Location::Youtube {
            id,
            prefetched: None,
        },
        title: title.to_owned(),
        artist: None,
        duration: None,
    }
}

fn lasting(seconds: u64, track: TrackRef) -> TrackRef {
    TrackRef {
        duration: Some(Duration::from_secs(seconds)),
        ..track
    }
}

const CHANNEL: &str = r#"{"_type": "url", "ie_key": "YoutubeTab", "id": "UCUA1ePKqcK8iwG6wCmT0IOw", "title": "Hubert.", "url": "https://www.youtube.com/channel/UCUA1ePKqcK8iwG6wCmT0IOw"}"#;

fn search_json(entries: &str) -> String {
    format!(
        r#"{{"_type": "playlist", "id": "daft punk", "title": "daft punk", "entries": [{entries}]}}"#
    )
}

fn entry(id: &str, title: &str) -> String {
    format!(
        r#"{{"_type": "url", "ie_key": "Youtube", "id": "{id}", "title": "{title}", "url": "https://www.youtube.com/watch?v={id}"}}"#
    )
}

fn open_stream(yt_dlp: &Path) -> Box<dyn Read + Send> {
    open_config(yt_dlp, &config())
}

fn open_config(yt_dlp: &Path, config: &YoutubeConfig) -> Box<dyn Read + Send> {
    let id = "5NV6Rdv1a3I".parse().unwrap();
    match open(yt_dlp, config, &id, None, &Stopper::new()).unwrap() {
        AudioInput::Stream(reader) => reader,
        AudioInput::File(_) => panic!("expected a stream"),
    }
}

fn printing(json: &str) -> String {
    format!("cat <<'JSON'\n{json}\nJSON")
}

fn video_script() -> String {
    printing(VIDEO_JSON)
}

const PROXY: &str = "socks5h://bot:hunter2-very-secret@vpn.example:1080";

fn with_proxy() -> YoutubeConfig {
    with_proxy_url(PROXY)
}

fn with_proxy_url(url: &str) -> YoutubeConfig {
    let proxy = Proxy::try_from(Secret::try_from(SecretString::from(url)).unwrap()).unwrap();
    YoutubeConfig {
        proxy: Some(proxy),
        ..config()
    }
}

fn parse_output(json: &[u8]) -> Result<Found, YoutubeError> {
    parse(json, Live::Allowed)
}
