//! What the lookup of a video found out, so its stream starts without asking YouTube again.

use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{Map, Value};

/// How long the links of a lookup are used. YouTube keeps them for about six hours, a
/// shorter time leaves room for a proxy that changed its address since. An older lookup,
/// or one YouTube refuses, is done again by the stream.
const FRESH_FOR: Duration = Duration::from_secs(60 * 60);

/// What `yt-dlp` does not need to start the stream. The captions alone are about 500 KB
/// of the 670 KB of a video.
const UNNEEDED: [&str; 9] = [
    "automatic_captions",
    "subtitles",
    "thumbnails",
    "requested_downloads",
    "requested_formats",
    "description",
    "chapters",
    "tags",
    "heatmap",
];

/// The JSON of `yt-dlp` about one video, with signed links to its formats. Never shown
/// or logged, its `Debug` leaves it out.
#[derive(Clone)]
pub struct Prefetched {
    json: Arc<str>,
    expires: Instant,
}

impl Prefetched {
    /// `None` when `json` is not an object with formats, `yt-dlp` could not start from it.
    pub(super) fn new(json: &[u8]) -> Option<Self> {
        let mut info: Map<String, Value> = serde_json::from_slice(json).ok()?;
        let has_formats = info
            .get("formats")
            .and_then(Value::as_array)
            .is_some_and(|formats| !formats.is_empty());
        if !has_formats {
            return None;
        }
        for key in UNNEEDED {
            info.remove(key);
        }
        Some(Self {
            json: Value::Object(info).to_string().into(),
            expires: Instant::now() + FRESH_FOR,
        })
    }

    /// The JSON while its links are fresh, see `FRESH_FOR`.
    pub(super) fn fresh(&self) -> Option<Arc<str>> {
        (Instant::now() < self.expires).then(|| Arc::clone(&self.json))
    }

    #[cfg(test)]
    pub(super) fn json(&self) -> &str {
        &self.json
    }

    #[cfg(test)]
    pub(super) fn expired(self) -> Self {
        Self {
            expires: Instant::now(),
            ..self
        }
    }
}

impl fmt::Debug for Prefetched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prefetched").finish_non_exhaustive()
    }
}

/// The same lookup, its links are not compared.
impl PartialEq for Prefetched {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.json, &other.json)
    }
}

impl Eq for Prefetched {}
