//! HLS: a station that sends its audio as short files listed by a playlist (`.m3u8`)
//! that it renews every few seconds. The bot reads the playlist itself and fetches the
//! files one after another, through the same checked client as any other link. ffmpeg
//! gets them joined into one stream, it never reaches the station.
//!
//! - A master playlist lists variants of the stream. The smallest variant of sound
//!   alone that is not below `audio.bitrate` plays: more is lost on the way to
//!   TeamSpeak anyway. Else its separate audio, or the smallest variant when they all
//!   hold video (ffmpeg takes only the sound).
//! - Encrypted streams are refused, the bot plays no protected content.
//! - TODO: fMP4 (`#EXT-X-MAP`) and byte ranges are refused for now.
//! - TODO: the song a station plays now, some send it in ID3 tags of their files.
//! - TODO: `#EXT-X-DISCONTINUITY` is not followed, a station that changes the format of
//!   its files there (an advert in another container) would play badly from then on.
//! - A playlist that ends (`#EXT-X-ENDLIST`) is a recording, refused like a file.
//! - Many requests make one stream, so a file or a playlist that fails is left for the
//!   next look at the playlist. The stream fails only once nothing was heard for as long
//!   as a stalled stream.

use std::{io, mem, time::Duration};

use reqwest::Client;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};
use tracing::debug;
use url::Url;

use super::{
    Bitrate, Limit, RadioError, chain,
    net::{client, get, is_web},
    station::{StreamUrl, decode},
    stream::{Listened, UNHEARD},
};

/// A playlist with a long window (live TV keeps hours) is bigger than any other.
pub(super) const MAX_PLAYLIST: usize = 1024 * 1024;
/// One file of the stream, a few seconds of audio, or of video in a stream that has no
/// variant without it.
pub(super) const MAX_SEGMENT: usize = 8 * 1024 * 1024;
/// Files before the end of the playlist a stream starts at, as HLS asks of a player:
/// the newest file may not be complete everywhere yet.
const LIVE_SEGMENTS: u64 = 3;
/// New files taken at once. A station that lists more is too far ahead, the stream
/// goes on near the end of its playlist.
const MAX_NEW: u64 = 10;
/// A variant that does not say what it holds and asks for more bit/s holds video. Sound
/// alone stays below it, even 320 kbit/s AAC with its container.
const MAX_AUDIO: u64 = 512_000;
/// The longest wait between two looks at the playlist a station may ask for.
const MAX_TARGET: u64 = 60;
/// The audio of a file goes to ffmpeg in pieces, so the channel to it holds a few
/// seconds like for a stream.
const PIECE: usize = 4 * 1024;
/// How long nothing may be heard before the stream counts as stopped, at least three
/// times the time between two files.
const STALLED: Limit = Limit {
    test: Duration::from_millis(400),
    real: Duration::from_secs(20),
};
/// How long a playlist or one file may take to come whole.
const FETCH_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(1),
    real: Duration::from_secs(30),
};

/// What a playlist holds.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Playlist {
    Master(Vec<Variant>),
    Media(Media),
}

/// One variant of a master playlist, or its separate audio.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Variant {
    pub(super) url: Url,
    /// In bit/s, 0 when not given.
    pub(super) bandwidth: u64,
    pub(super) holds: Holds,
}

/// What a variant holds, as far as the playlist says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Holds {
    /// Sound alone, its codecs say so.
    Audio,
    /// Sound for variants of video, listed apart (`#EXT-X-MEDIA`).
    SeparateAudio,
    Video,
    /// It gives no codecs.
    Unknown,
}

/// A media playlist: the files of the stream, numbered from `sequence`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Media {
    /// The longest file in seconds, how often the playlist is renewed.
    pub(super) target: u64,
    pub(super) sequence: u64,
    pub(super) segments: Vec<Url>,
    /// A recording, the playlist is complete.
    pub(super) ended: bool,
}

/// Whether the text of an `.m3u` playlist is HLS.
pub(super) fn is_hls(text: &str) -> bool {
    text.lines().any(|line| line.trim().starts_with("#EXT-X-"))
}

/// The playlist in `text`, its links read against `base`. Only `http` and `https`.
pub(super) fn parse(text: &str, base: &Url) -> Result<Playlist, RadioError> {
    let mut variants = Vec::new();
    let mut segments = Vec::new();
    let mut variant = None;
    let mut target = None;
    let mut sequence: u64 = 0;
    let mut ended = false;
    let lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    for line in lines {
        if let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            variant = Some(list);
        } else if let Some(list) = line.strip_prefix("#EXT-X-MEDIA:") {
            if attribute(list, "TYPE") == Some("AUDIO")
                && let Some(uri) = attribute(list, "URI")
            {
                variants.push(Variant {
                    url: link(base, uri)?,
                    bandwidth: 0,
                    holds: Holds::SeparateAudio,
                });
            }
        } else if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            target = seconds(value);
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = value.trim().parse().map_err(|_| RadioError::BadAnswer)?;
        } else if let Some(list) = line
            .strip_prefix("#EXT-X-KEY:")
            .or_else(|| line.strip_prefix("#EXT-X-SESSION-KEY:"))
        {
            if attribute(list, "METHOD") != Some("NONE") {
                return Err(RadioError::Encrypted);
            }
        } else if line.starts_with("#EXT-X-MAP") || line.starts_with("#EXT-X-BYTERANGE") {
            return Err(RadioError::Hls);
        } else if line == "#EXT-X-ENDLIST" || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
            ended = true;
        } else if !line.starts_with('#') {
            let url = link(base, line)?;
            match variant.take() {
                Some(list) => variants.push(Variant {
                    url,
                    bandwidth: attribute(list, "BANDWIDTH")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or_default(),
                    holds: holds(list),
                }),
                None => segments.push(url),
            }
        }
    }
    if !variants.is_empty() {
        return Ok(Playlist::Master(variants));
    }
    // The files are counted on from `sequence`, a number near the largest one would
    // overflow.
    if sequence.checked_add(segments.len() as u64).is_none() {
        return Err(RadioError::BadAnswer);
    }
    Ok(Playlist::Media(Media {
        target: target.ok_or(RadioError::BadAnswer)?.clamp(1, MAX_TARGET),
        sequence,
        segments,
        ended,
    }))
}

/// A link of a playlist read against `base`, only `http` and `https`.
fn link(base: &Url, line: &str) -> Result<Url, RadioError> {
    base.join(line)
        .ok()
        .filter(is_web)
        .ok_or(RadioError::BadAnswer)
}

/// Whole seconds, rounded up: HLS asks for a whole number, some stations write `6.0`.
fn seconds(value: &str) -> Option<u64> {
    let seconds = value.trim().parse::<f64>().ok()?;
    // The cast saturates, the caller bounds the time anyway.
    (seconds.is_finite() && seconds >= 0.0).then(|| seconds.ceil() as u64)
}

/// The value of `name` in an attribute list, `A=1,B="x,y"`, without its quotes.
fn attribute<'a>(list: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = list;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, next) = quoted.split_once('"')?;
                (value, next.strip_prefix(',').unwrap_or(next))
            }
            None => after.split_once(',').unwrap_or((after, "")),
        };
        if key.trim() == name {
            return Some(value.trim());
        }
        rest = next;
    }
    None
}

/// What a variant holds: video when it gives a picture size or a video codec.
fn holds(list: &str) -> Holds {
    const VIDEO: &[&str] = &[
        "avc1", "avc3", "hvc1", "hev1", "dvh1", "dvhe", "vp08", "vp09", "av01",
    ];
    let codecs = attribute(list, "CODECS");
    let video_codec = codecs.is_some_and(|codecs| {
        codecs
            .split(',')
            .map(str::trim)
            .any(|codec| VIDEO.iter().any(|video| codec.starts_with(video)))
    });
    if video_codec || attribute(list, "RESOLUTION").is_some() {
        Holds::Video
    } else if codecs.is_some() {
        Holds::Audio
    } else {
        Holds::Unknown
    }
}

/// The variant that plays. Of those with sound alone, also those that do not say what
/// they hold but ask for no more than sound does, the smallest one not below `bitrate`,
/// or the biggest one. Else the separate audio, else the smallest variant.
pub(super) fn choose(variants: &[Variant], bitrate: Bitrate) -> Option<&Variant> {
    let wanted = u64::from(bitrate.get()) * 1000;
    let audio = || {
        variants.iter().filter(|variant| match variant.holds {
            Holds::Audio => true,
            Holds::Unknown => variant.bandwidth <= MAX_AUDIO,
            Holds::SeparateAudio | Holds::Video => false,
        })
    };
    audio()
        .filter(|variant| variant.bandwidth >= wanted)
        .min_by_key(|variant| variant.bandwidth)
        .or_else(|| audio().max_by_key(|variant| variant.bandwidth))
        .or_else(|| {
            variants
                .iter()
                .find(|variant| variant.holds == Holds::SeparateAudio)
        })
        .or_else(|| variants.iter().min_by_key(|variant| variant.bandwidth))
}

impl Playlist {
    /// The media playlist, a master playlist here would be nested.
    fn into_media(self) -> Result<Media, RadioError> {
        match self {
            Self::Media(media) => Ok(media),
            Self::Master(_) => Err(RadioError::NestedPlaylist),
        }
    }
}

impl Media {
    /// The number after the last file, `parse` made sure it fits.
    fn end(&self) -> u64 {
        self.sequence + self.segments.len() as u64
    }

    /// The number of the first file to take. `next` while the playlist lists it and is
    /// not too far ahead, or is a little behind it: an older copy of the playlist, from
    /// another server of the station, plays nothing again. Else near the end.
    pub(super) fn start(&self, next: Option<u64>) -> u64 {
        let end = self.end();
        match next {
            Some(next) if next >= self.sequence && next.abs_diff(end) <= MAX_NEW => next,
            _ => end.saturating_sub(LIVE_SEGMENTS).max(self.sequence),
        }
    }

    /// The files from number `first` on.
    fn since(&self, first: u64) -> impl Iterator<Item = (u64, &Url)> {
        (self.sequence..)
            .zip(&self.segments)
            .filter(move |(number, _)| *number >= first)
    }
}

/// `fetching`, failed with `Timeout` once it takes longer than `limit`.
async fn in_time<T>(
    limit: Duration,
    fetching: impl Future<Output = Result<T, RadioError>>,
) -> Result<T, RadioError> {
    timeout(limit, fetching)
        .await
        .unwrap_or(Err(RadioError::Timeout))
}

/// The text of the playlist at `url` and the link after its redirects.
async fn fetch(client: &Client, url: &Url) -> Result<(Url, String), RadioError> {
    in_time(FETCH_TIMEOUT.get(), async {
        let mut answer = get(client, url, false).await?;
        let body = answer
            .body(MAX_PLAYLIST)
            .await?
            .ok_or(RadioError::BadAnswer)?;
        Ok((answer.url().clone(), decode(&body)))
    })
    .await
}

/// The media playlist of `text`, the playlist at `at`, through the variant that plays
/// at `bitrate` when it is a master playlist. With the link it is renewed from. It may
/// have ended, see `check`.
pub(super) async fn media(
    client: &Client,
    at: Url,
    text: &str,
    bitrate: Bitrate,
) -> Result<(Url, Media), RadioError> {
    let (at, media) = match parse(text, &at)? {
        Playlist::Media(media) => (at, media),
        Playlist::Master(variants) => {
            let variant = choose(&variants, bitrate).ok_or(RadioError::EmptyPlaylist)?;
            let (at, text) = fetch(client, &variant.url).await?;
            let media = parse(&text, &at)?.into_media()?;
            (at, media)
        }
    };
    if media.segments.is_empty() {
        return Err(RadioError::EmptyPlaylist);
    }
    Ok((at, media))
}

/// The media playlist of the station at `stream`, see `media`.
async fn connect(
    client: &Client,
    stream: &Url,
    bitrate: Bitrate,
) -> Result<(Url, Media), RadioError> {
    let (at, text) = fetch(client, stream).await?;
    media(client, at, &text, bitrate).await
}

/// Whether `media` plays, when the station is added. A playlist that ended is a
/// recording, refused like a file. The station must give the file a stream starts
/// with, some give theirs only to some listeners, in some countries for one.
pub(super) async fn check(client: &Client, media: &Media) -> Result<(), RadioError> {
    if media.ended {
        return Err(RadioError::File);
    }
    let (_, first) = media
        .since(media.start(None))
        .next()
        .ok_or(RadioError::EmptyPlaylist)?;
    in_time(FETCH_TIMEOUT.get(), get(client, first, false)).await?;
    Ok(())
}

/// A time a playlist gives, shorter in the tests of a stalled server.
fn playlist_time(seconds: u64) -> Duration {
    let time = Duration::from_secs(seconds);
    Limit {
        test: time / 10,
        real: time,
    }
    .get()
}

/// Where a listening stopped: the file to go on with and how much of it ffmpeg has.
#[derive(Debug, Default)]
pub(super) struct Position {
    next: Option<u64>,
    sent: usize,
}

/// One listening to the HLS stream: from where `position` says while the playlist still
/// lists that file, else from near its end, then each new file. `position` is kept for
/// the next listening. Waits for ffmpeg to take each file, a file is not worth fetching
/// while nobody hears it. The variant is chosen for `bitrate` again each time.
pub(super) async fn listen(
    stream: &StreamUrl,
    bitrate: Bitrate,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    position: &mut Position,
) -> Result<Listened, RadioError> {
    let client = client()?;
    let (mut at, mut media) = connect(client, &stream.0, bitrate).await?;
    let mut loaded = Instant::now();
    let mut heard = Instant::now();
    // Told when the stream stalls: the last file that failed since anything was heard,
    // and the playlist when its last look failed.
    let mut file_failure = None;
    let mut playlist_failure = None;
    loop {
        let target = playlist_time(media.target);
        let stalled = (target * 3).max(STALLED.get());
        let first = media.start(position.next);
        if position.next != Some(first) {
            if position.next.is_some() {
                debug!(
                    "the HLS radio at {} went on near the end of its playlist",
                    stream.host()
                );
            }
            position.sent = 0;
        }
        let fresh = first < media.end();
        for (number, segment) in media.since(first) {
            // A file that would come after the stream counts as stalled is not waited for.
            let left = stalled.saturating_sub(heard.elapsed());
            if left.is_zero() {
                break;
            }
            let audio = match file(client, segment, left).await {
                Ok(audio) => audio,
                Err(err) if err.is_failure() => {
                    debug!(
                        "a file of the HLS radio at {} is left out: {}",
                        stream.host(),
                        chain(&err)
                    );
                    file_failure = Some(err);
                    position.next = Some(number + 1);
                    position.sent = 0;
                    continue;
                }
                Err(err) => return Err(err),
            };
            let skip = mem::take(&mut position.sent).min(audio.len());
            if let Some((listened, sent)) = send(sender, &audio[skip..]).await {
                position.next = Some(number);
                position.sent = skip + sent;
                return Ok(listened);
            }
            position.next = Some(number + 1);
            if audio.len() > skip {
                heard = Instant::now();
                file_failure = None;
            }
        }
        if media.ended {
            return Err(RadioError::Ended);
        }
        if heard.elapsed() >= stalled {
            return Err(playlist_failure
                .or(file_failure)
                .unwrap_or(RadioError::Stalled));
        }
        // Counted from the last look, as HLS asks: a file that took long to reach ffmpeg
        // does not hold back the next one.
        let wait = if fresh { target } else { target / 2 };
        sleep_until(loaded + wait).await;
        loaded = Instant::now();
        match renew(client, &at).await {
            Ok(renewed) => {
                media = renewed;
                playlist_failure = None;
            }
            Err(err) if err.is_failure() => {
                debug!(
                    "the playlist of the HLS radio at {} failed: {}",
                    stream.host(),
                    chain(&err)
                );
                // Its link may have been valid only for a while, the link of the station
                // leads to the one valid now.
                match connect(client, &stream.0, bitrate).await {
                    Ok((again, renewed)) => {
                        at = again;
                        media = renewed;
                        playlist_failure = None;
                    }
                    Err(again) if again.is_failure() => playlist_failure = Some(err),
                    Err(again) => return Err(again),
                }
            }
            Err(err) => return Err(err),
        }
    }
}

/// The media playlist at `at` once more, its links read where it may have moved.
async fn renew(client: &Client, at: &Url) -> Result<Media, RadioError> {
    let (moved, text) = fetch(client, at).await?;
    parse(&text, &moved)?.into_media()
}

/// One file of the stream, at most `MAX_SEGMENT` bytes, within `limit` and at most
/// `FETCH_TIMEOUT`.
async fn file(client: &Client, url: &Url, limit: Duration) -> Result<Vec<u8>, RadioError> {
    in_time(limit.min(FETCH_TIMEOUT.get()), async {
        get(client, url, false)
            .await?
            .body(MAX_SEGMENT)
            .await?
            .ok_or(RadioError::BadAnswer)
    })
    .await
}

/// Sends `audio` to ffmpeg in pieces. `Some` when the stream ends here, with the bytes
/// ffmpeg got: ffmpeg is gone, or took nothing for `UNHEARD`.
async fn send(
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    audio: &[u8],
) -> Option<(Listened, usize)> {
    let pieces = audio.len().div_ceil(PIECE);
    for (sent, piece) in audio.chunks(PIECE).enumerate() {
        match timeout(UNHEARD, sender.send(Ok(piece.to_vec()))).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Some((Listened::Closed, sent * PIECE)),
            Err(_) => {
                let unheard = Listened::Unheard {
                    dropped: pieces - sent,
                };
                return Some((unheard, sent * PIECE));
            }
        }
    }
    None
}
