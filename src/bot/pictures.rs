//! The picture of the song as the bot's avatar, for `avatar = "song"` in `on_song_start`.
//! It is fetched and made in the background, the client shows it over `teamspeak.avatar`
//! until no song plays any more, a pause keeps it.
//!
//! The delay of `on_song_start` keeps a quick `!next` from fetching the picture of every
//! song it skips. A newer song stops the fetch of the one before.

use std::{path::Path, sync::Arc};

use anyhow::Context;
use tokio::task::{JoinError, JoinSet};
use tracing::{Instrument, debug, info, warn};
use url::Url;

use super::Bot;
use crate::{
    sources::radio,
    teamspeak::{Avatar, TeamspeakRequest, make_avatar},
};

/// A finished picture: the stream of the song it belongs to, see `player::Current`, and
/// the avatar made of it.
pub(super) type PictureDone = (u64, anyhow::Result<Avatar>);

impl Bot {
    /// Shows the picture of the song that plays, `teamspeak.avatar` for a song without
    /// one. The one shown stays until the new one is ready.
    pub(super) fn show_picture(&mut self) {
        let Some(current) = self.player.current() else {
            return;
        };
        let stream = current.stream;
        let picture = current.track.picture.clone();
        self.drop_pictures();
        self.picture_shown = true;
        let Some(url) = picture else {
            debug!("the song has no picture, the avatar is teamspeak.avatar");
            self.outbox.push(TeamspeakRequest::SetSongAvatar(None));
            return;
        };
        let ffmpeg = self.config().paths.ffmpeg_path.clone();
        self.pictures
            .spawn(async move { (stream, make_picture(&ffmpeg, &url).await) }.in_current_span());
    }

    /// The picture is shown when its song still plays. One that could not be made gives
    /// way to `teamspeak.avatar`, the picture of the song before must not stay.
    pub(super) fn picture_done(&mut self, joined: Result<PictureDone, JoinError>) {
        let (stream, result) = match joined {
            Ok(done) => done,
            Err(err) => {
                warn!("making the picture of the song panicked: {err}");
                self.outbox.push(TeamspeakRequest::SetSongAvatar(None));
                return;
            }
        };
        if self.player.current().map(|current| current.stream) != Some(stream) {
            debug!("the picture of a song that no longer plays is dropped");
            return;
        }
        let avatar = match result {
            Ok(avatar) => Some(Arc::new(avatar)),
            Err(err) => {
                info!("{err:#}, teamspeak.avatar is shown");
                None
            }
        };
        self.outbox.push(TeamspeakRequest::SetSongAvatar(avatar));
    }

    /// After every turn: once no song plays, the avatar is `teamspeak.avatar` again.
    pub(super) fn end_picture(&mut self) {
        if self.player.current().is_none() {
            self.hide_picture();
        }
    }

    /// `teamspeak.avatar` again, a picture still being made is dropped.
    pub(super) fn hide_picture(&mut self) {
        if !self.picture_shown {
            return;
        }
        self.picture_shown = false;
        self.drop_pictures();
        self.outbox.push(TeamspeakRequest::SetSongAvatar(None));
    }

    /// Stops the picture being made. The old set is dropped, not emptied with `abort_all`,
    /// which leaves the result of a task that ended already for `join_next`.
    fn drop_pictures(&mut self) {
        self.pictures = JoinSet::new();
    }
}

/// The avatar made of the picture at `url`. The error names where it came from by its
/// host only, the rest of a link may hold a token.
pub(super) async fn make_picture(ffmpeg: &Path, url: &Url) -> anyhow::Result<Avatar> {
    let host = url.host_str().unwrap_or_default();
    let made = async {
        let image = radio::picture(url)
            .await
            .map_err(anyhow::Error::msg)
            .context("cannot fetch it")?;
        make_avatar(ffmpeg, image).await
    };
    made.await
        .with_context(|| format!("the picture of the song from {host}"))
}
