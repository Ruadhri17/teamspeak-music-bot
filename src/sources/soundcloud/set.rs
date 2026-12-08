//! The tracks of a set (an album or a playlist), read in parts so the first ones play
//! within seconds.

use std::{num::NonZeroUsize, path::Path, time::Duration};

use tracing::{debug, warn};

use super::{
    NO_FORMATS, SoundcloudError,
    output::{SET_LINE, Set, TRACK_LINE, parse_set},
    with_formats,
};
use crate::sources::{
    Early, Found, Playlist,
    yt_dlp::{self, LOOKUP_TIMEOUT, Limits, PRINTING, Printed, RunError, YtDlp},
};

/// Reading a track of a set takes about 0.35 s, checking one with its formats about 1 s,
/// this leaves room for a slow answer. A run that stalls ends sooner, see `per_track`.
const SET_TRACK_TIME: Duration = Duration::from_secs(1);
/// The tracks of a set read in its first part: few, so they play within seconds.
const FIRST_PART: usize = 10;
/// The tracks of a set read in each later part. Every part reads the set again, a larger
/// part spreads that.
const PART: usize = 50;

/// For a run over `len` tracks that prints each one when it is read: enough time for all
/// of them, but a run that prints nothing for as long as a lookup takes has stalled.
fn per_track(len: NonZeroUsize) -> Limits {
    let len = u32::try_from(len.get()).unwrap_or(u32::MAX);
    Limits {
        total: LOOKUP_TIMEOUT.saturating_add(SET_TRACK_TIME.saturating_mul(len)),
        silence: yt_dlp::silence(),
    }
}

/// The tracks of a set in order, at most `limit` of them. With `early` they are read in
/// parts: a part goes to `early` as soon as it is read when more follow, the last one is
/// returned. A part with nothing to play does not end the set, the set is refused only
/// when no part has a track. A later part that cannot be read is tried once more, then
/// ends the set with its error, the bot tells it with what went out before.
pub(super) async fn set(
    yt_dlp: &Path,
    target: &str,
    limit: NonZeroUsize,
    early: Option<Early<'_>>,
) -> Result<Found, SoundcloudError> {
    let mut size = if early.is_some() {
        FIRST_PART
    } else {
        limit.get()
    };
    let mut first: usize = 1;
    let mut sent = None;
    let mut refused = None;
    loop {
        let last = limit.get().min(first.saturating_add(size - 1));
        let len = NonZeroUsize::new(last + 1 - first).expect("a part holds at least one track");
        let read = match read_part(yt_dlp, target, first, len).await {
            // A passing failure of a later part would cut the set short, it is tried again.
            Err(err) if first > 1 => {
                warn!("reading tracks {first} to {last} of {target} failed, trying again: {err}");
                read_part(yt_dlp, target, first, len).await
            }
            read => read,
        };
        let (part, checked) = match read {
            Ok(read) => read,
            Err(err) => {
                if first > 1 {
                    warn!(
                        "reading tracks {first} to {last} of {target} failed, the set ends there: {err}"
                    );
                }
                return Err(err);
            }
        };
        let more = last < limit.get() && part.may_go_on(last);
        match part.finish(&checked) {
            Ok(found) if !more => return Ok(found),
            Ok(found) => {
                sent = found.playlist.clone();
                if let Some(early) = early {
                    early(found);
                }
            }
            Err(err) => {
                left_out(target, first, last, &err);
                if !more {
                    return ended(sent, refused.unwrap_or(err));
                }
                refused.get_or_insert(err);
            }
        }
        first = last + 1;
        size = PART;
    }
}

/// A part of a set that gives nothing to play. A refusal is expected, any other error is
/// worth a look.
fn left_out(target: &str, first: usize, last: usize, err: &SoundcloudError) {
    match err {
        SoundcloudError::Preview
        | SoundcloudError::NoStream
        | SoundcloudError::Drm
        | SoundcloudError::NoResults => {
            debug!("tracks {first} to {last} of {target} have nothing to play: {err}");
        }
        _ => warn!("tracks {first} to {last} of {target} are left out: {err:?}"),
    }
}

/// The end of a set whose last part gave nothing: the reason when no part went out, else
/// nothing more.
fn ended(sent: Option<Playlist>, err: SoundcloudError) -> Result<Found, SoundcloudError> {
    let playlist = sent.ok_or(err)?;
    Ok(Found {
        tracks: Vec::new(),
        playlist: Some(playlist),
    })
}

/// `len` tracks of a set from `first` on, without their formats: reading them takes a
/// request per format and track. So a geo-blocked track of a set is only told when it
/// plays, a DRM one is told by a warning. A track `yt-dlp` could not read is left out.
/// The output of the run that checks the doubtful tracks with their formats comes with
/// them, see `Set::finish`.
async fn read_part(
    yt_dlp: &Path,
    target: &str,
    first: usize,
    len: NonZeroUsize,
) -> Result<(Set, Vec<u8>), SoundcloudError> {
    let last = first + len.get() - 1;
    let mut run = YtDlp::with_warnings(yt_dlp);
    run.command
        .args(NO_FORMATS)
        .args(PRINTING)
        .args(["--print", SET_LINE, "--print", TRACK_LINE])
        .arg("--playlist-items")
        .arg(format!("{first}:{last}"));
    let (stdout, warnings) = match run
        .output_with_warnings(&[target], per_track(len), no_reason)
        .await
    {
        Ok(Printed { stdout, warnings }) => (stdout, warnings),
        // A track it could not read has no line, the others are there.
        Err(RunError::Failed { stdout, stderr, .. }) if !stdout.is_empty() => (stdout, stderr),
        Err(err) => return Err(err.into()),
    };
    let set = parse_set(&stdout, &warnings)?;
    let doubtful = set.doubtful();
    let Some(len) = NonZeroUsize::new(doubtful.len()) else {
        return Ok((set, Vec::new()));
    };
    let targets: Vec<&str> = doubtful.iter().map(String::as_str).collect();
    // Doubtful tracks that were not checked are left out, the rest of the set stays.
    let checked = match with_formats(yt_dlp)
        .output(&targets, per_track(len), no_reason)
        .await
    {
        Ok(lines) | Err(RunError::Failed { stdout: lines, .. }) => lines,
        Err(RunError::Timeout { stdout }) => {
            warn!(
                "checking {len} tracks of a set took too long, the ones not checked are left out"
            );
            stdout
        }
        Err(err) => return Err(err.into()),
    };
    Ok((set, checked))
}

/// For a run over several tracks: a reason in the error output belongs to one of them,
/// not to the whole run.
fn no_reason(_: &str) -> Option<SoundcloudError> {
    None
}
