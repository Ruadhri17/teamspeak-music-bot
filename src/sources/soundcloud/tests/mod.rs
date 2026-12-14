mod drm;
mod link;
mod lookup;
mod output;
mod search;
mod set;
mod stream;

use std::{
    num::NonZeroUsize,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use tempfile::TempDir;
use url::Url;

use crate::sources::{
    Early, Found, Location, QueryType, SearchKind, TrackRef,
    soundcloud::{
        SoundcloudError, TrackId,
        output::{CHECKED_LINE, SET_LINE, TRACK_LINE},
        resolve,
    },
    tests,
};

const LIMIT: NonZeroUsize = NonZeroUsize::new(100).unwrap();

fn id(text: &str) -> TrackId {
    text.parse().unwrap()
}

fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    tests::fake_yt_dlp(&tests::logged(script))
}

fn printing(output: &str) -> String {
    format!("cat <<'EOF'\n{output}\nEOF")
}

fn failing_after(output: &str) -> String {
    format!("{}\n{NOT_FOUND}", printing(output))
}

fn answering(cases: &[(&str, &str)]) -> String {
    let cases: String = cases
        .iter()
        .map(|(pattern, script)| format!("*{pattern}*)\n{script}\n;;\n"))
        .collect();
    format!("case \"$*\" in\n{cases}*) exit 1 ;;\nesac")
}

fn ignored(_: Found) {}

async fn resolve_with(
    path: &Path,
    query: QueryType,
    kind: SearchKind,
) -> Result<Found, SoundcloudError> {
    let early: Early<'_> = &ignored;
    resolve(path, &query, kind, LIMIT, Some(early)).await
}

const GEO: &str = "echo 'ERROR: [soundcloud] This video is not available from your location due to geo restriction' >&2; exit 1";
const NO_FORMAT: &str = "echo 'ERROR: [soundcloud] 2033868592: Requested format is not available. Use --list-formats for a list of available formats' >&2; exit 1";
const NOT_FOUND: &str = "echo 'ERROR: [soundcloud] x: HTTP Error 404: Not Found' >&2; exit 1";
const DRM: &str = "echo 'ERROR: [soundcloud] 1: This video is DRM protected' >&2; exit 1";

fn with_formats(targets: &str) -> String {
    format!(
        "--ignore-config --no-warnings --simulate --output-na-placeholder null \
         --print {CHECKED_LINE} -- {targets}"
    )
}

fn drm_error(ids: &[&str]) -> String {
    let lines: String = ids
        .iter()
        .map(|id| format!("echo 'ERROR: [soundcloud] {id}: This video is DRM protected' >&2\n"))
        .collect();
    format!("{lines}exit 1")
}

fn track(id_text: &str, title: &str) -> TrackRef {
    TrackRef {
        location: Location::Soundcloud {
            id: id(id_text),
            page: None,
        },
        title: title.to_owned(),
        artist: None,
        duration: None,
        picture: None,
    }
}

fn lasting(seconds: f64, track: TrackRef) -> TrackRef {
    TrackRef {
        duration: Some(Duration::from_secs_f64(seconds)),
        ..track
    }
}

fn result(id: &str, title: &str, duration: f64) -> String {
    format!(r#"{{"_type": "url", "id": "{id}", "title": "{title}", "duration": {duration}}}"#)
}

fn results(entries: &[String]) -> String {
    format!(
        r#"{{"_type": "playlist", "id": "x", "title": "x", "entries": [{}]}}"#,
        entries.join(",")
    )
}

fn track_line(id: &str, title: &str, duration: f64) -> String {
    format!(r#"{{"kind": "track", "id": "{id}", "title": "{title}", "duration": {duration}}}"#)
}

fn set_line(title: &str, count: usize) -> String {
    format!(r#"{{"kind": "set", "title": "{title}", "count": {count}}}"#)
}

fn checked(id: &str, title: &str, formats: &[&str]) -> String {
    let formats: Vec<String> = formats
        .iter()
        .map(|format| format!(r#""{format}""#))
        .collect();
    format!(
        r#"{{"kind": "checked", "id": "{id}", "title": "{title}", "formats": [{}]}}"#,
        formats.join(",")
    )
}

fn lines(lines: &[String]) -> String {
    lines.join("\n")
}

fn expanded(webpage_url: &str) -> String {
    format!(r#"{{"_type": "playlist", "webpage_url": "{webpage_url}", "entries": []}}"#)
}

fn set_link() -> QueryType {
    QueryType::Link(Url::parse("https://soundcloud.com/lofi_girl/sets/chill-guitar?si=x").unwrap())
}

fn set_details() -> String {
    set_part("1:10")
}

fn numbered_tracks(ids: RangeInclusive<usize>, duration: f64) -> Vec<TrackRef> {
    ids.map(|id| lasting(duration, track(&id.to_string(), &format!("t{id}"))))
        .collect()
}

fn part(ids: RangeInclusive<usize>, duration: f64, count: usize) -> String {
    let mut part = numbered(ids, duration);
    part.push(set_line("Mix", count));
    printing(&lines(&part))
}

async fn resolve_in_parts(
    path: &Path,
    limit: usize,
) -> (Result<Found, SoundcloudError>, Vec<Found>) {
    let parts = Mutex::new(Vec::new());
    let early = |found: Found| parts.lock().unwrap().push(found);
    let early: Early<'_> = &early;
    let limit = NonZeroUsize::new(limit).unwrap();
    let found = resolve(path, &set_link(), SearchKind::Track, limit, Some(early)).await;
    (found, parts.into_inner().unwrap())
}

fn set_part(items: &str) -> String {
    format!(
        "--ignore-config --ignore-no-formats-error \
         --extractor-args soundcloud:formats=none --simulate --output-na-placeholder null \
         --print {SET_LINE} --print {TRACK_LINE} --playlist-items {items} \
         -- https://soundcloud.com/lofi_girl/sets/chill-guitar"
    )
}

fn numbered(ids: RangeInclusive<usize>, duration: f64) -> Vec<String> {
    ids.map(|id| track_line(&id.to_string(), &format!("t{id}"), duration))
        .collect()
}
