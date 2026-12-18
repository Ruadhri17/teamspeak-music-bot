use std::{
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use tempfile::TempDir;
use tokio::time::Instant;
use tsclientlib::{FiletransferHandle, MessageHandle};

use crate::teamspeak::{
    TeamspeakRequest,
    avatar::{Avatar, AvatarState, Step, UPLOAD_GIVE_UP, load_image, make_avatar},
};

fn image(dir: &TempDir, size: &str) -> PathBuf {
    drawn(dir, &format!("testsrc=size={size}"))
}

fn drawn(dir: &TempDir, source: &str) -> PathBuf {
    let path = dir.path().join("image.png");
    let status = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(source)
        .args(["-frames:v", "1"])
        .arg(&path)
        .status()
        .expect("ffmpeg is installed");
    assert!(status.success());
    path
}

fn dimensions(dir: &TempDir, image: &[u8]) -> String {
    let path = dir.path().join("avatar");
    std::fs::write(&path, image).unwrap();
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,width,height,pix_fmt",
        ])
        .args(["-of", "csv=p=0"])
        .arg(&path)
        .output()
        .expect("ffprobe is installed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn avatar(bytes: &[u8]) -> Avatar {
    Avatar::new(bytes.to_vec())
}

fn ready(state: &mut AvatarState, bytes: &[u8]) -> String {
    let load = state.start_load();
    let avatar = avatar(bytes);
    let hash = avatar.hash.clone();
    assert!(state.loaded(load, avatar));
    hash
}

fn upload(
    state: &mut AvatarState,
    on_server: &str,
    now: Instant,
) -> (FiletransferHandle, MessageHandle) {
    let Some(Step::Upload(avatar)) = state.next_step(on_server, now) else {
        panic!("no upload");
    };
    let id = state.new_id();
    let command = MessageHandle(100 + id.0);
    state.uploading(id, command, avatar, now);
    (id, command)
}

#[test]
fn the_hash_is_the_md5_in_lowercase_hex() {
    assert_eq!(avatar(b"abc").hash, "900150983cd24fb0d6963f7d28e17f72");
}

#[test]
fn nothing_wanted_clears_an_avatar_on_the_server() {
    let mut state = AvatarState::default();
    assert_eq!(state.next_step("", Instant::now()), None);
    assert_eq!(state.next_step("abc", Instant::now()), Some(Step::Clear));
}

#[test]
fn a_new_avatar_is_uploaded_and_the_same_one_is_not() {
    let mut state = AvatarState::default();
    let hash = ready(&mut state, b"a");
    assert_eq!(
        state.next_step("", Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"a"))))
    );
    assert_eq!(state.next_step(&hash, Instant::now()), None);
}

#[test]
fn while_loading_the_server_keeps_its_avatar() {
    let mut state = AvatarState::default();
    state.start_load();
    assert_eq!(state.next_step("abc", Instant::now()), None);
    assert_eq!(state.next_step("", Instant::now()), None);
}

#[test]
fn an_older_load_is_dropped() {
    let mut state = AvatarState::default();
    let first = state.start_load();
    let second = state.start_load();
    assert!(!state.loaded(first, avatar(b"old")));
    assert!(!state.is_current(first));
    assert!(state.loaded(second, avatar(b"new")));
    assert!(state.is_wanted(&avatar(b"new")));
}

#[test]
fn an_avatar_set_from_outside_drops_a_running_load() {
    let mut state = AvatarState::default();
    let load = state.start_load();
    state.set(Some(Arc::new(avatar(b"b"))));
    assert!(!state.loaded(load, avatar(b"a")));
    assert!(state.is_wanted(&avatar(b"b")));
}

#[test]
fn nothing_wanted_drops_a_running_load() {
    let mut state = AvatarState::default();
    let load = state.start_load();
    state.set(None);
    assert!(!state.loaded(load, avatar(b"a")));
    assert_eq!(state.next_step("abc", Instant::now()), Some(Step::Clear));
}

#[test]
fn the_picture_of_a_song_is_shown_over_the_avatar_and_gives_way_to_it() {
    let mut state = AvatarState::default();
    let own = ready(&mut state, b"own");
    let song = avatar(b"song");
    let song_hash = song.hash.clone();
    state.set_song(Some(Arc::new(song)));
    assert_eq!(
        state.next_step(&own, Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"song"))))
    );
    assert!(state.is_wanted(&avatar(b"song")));
    assert!(!state.is_wanted(&avatar(b"own")));
    assert_eq!(state.next_step(&song_hash, Instant::now()), None);
    state.set_song(None);
    assert_eq!(
        state.next_step(&song_hash, Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn the_picture_of_a_song_is_shown_without_an_avatar_and_cleared_after() {
    let mut state = AvatarState::default();
    let song = avatar(b"song");
    let song_hash = song.hash.clone();
    state.set_song(Some(Arc::new(song)));
    assert_eq!(
        state.next_step("", Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"song"))))
    );
    state.set_song(None);
    assert_eq!(
        state.next_step(&song_hash, Instant::now()),
        Some(Step::Clear)
    );
}

#[test]
fn the_picture_of_a_song_is_shown_while_the_avatar_loads() {
    let mut state = AvatarState::default();
    let load = state.start_load();
    state.set_song(Some(Arc::new(avatar(b"song"))));
    assert_eq!(
        state.next_step("abc", Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"song"))))
    );
    assert!(state.loaded(load, avatar(b"own")));
    assert!(state.is_wanted(&avatar(b"song")));
    state.set_song(None);
    assert!(state.is_wanted(&avatar(b"own")));
}

#[test]
fn a_new_avatar_during_a_song_waits_for_its_end() {
    let mut state = AvatarState::default();
    let song = avatar(b"song");
    let song_hash = song.hash.clone();
    state.set_song(Some(Arc::new(song)));
    state.set(Some(Arc::new(avatar(b"own"))));
    assert_eq!(state.next_step(&song_hash, Instant::now()), None);
    state.set_song(None);
    assert_eq!(
        state.next_step(&song_hash, Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn a_song_over_an_avatar_that_could_not_be_made_is_cleared_after_it() {
    let mut state = AvatarState::default();
    state.start_load();
    let song = avatar(b"song");
    let song_hash = song.hash.clone();
    state.set_song(Some(Arc::new(song)));
    state.set_song(None);
    assert_eq!(
        state.next_step(&song_hash, Instant::now()),
        Some(Step::Clear)
    );
}

#[test]
fn an_avatar_made_during_a_song_is_shown_after_it() {
    let mut state = AvatarState::default();
    let load = state.start_load();
    let song = avatar(b"song");
    let song_hash = song.hash.clone();
    state.set_song(Some(Arc::new(song)));
    assert!(state.loaded(load, avatar(b"own")));
    state.set_song(None);
    assert_eq!(
        state.next_step(&song_hash, Instant::now()),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn the_hash_set_last_counts_until_the_server_tells_it_back() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    state.set_song(Some(Arc::new(avatar(b"song"))));
    let (id, _) = upload(&mut state, &own, now);
    let song = state.upload_ended(id).unwrap();
    state.shown(&song.hash, MessageHandle(1));
    state.set_song(None);
    assert_eq!(
        state.next_step(&own, now),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn the_server_telling_back_the_hash_ends_its_wait() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    state.shown(&own, MessageHandle(2));
    assert_eq!(state.next_step(&own, now), None);
    assert_eq!(
        state.next_step("", now),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn a_cleared_avatar_counts_until_the_server_tells_it_back() {
    let mut state = AvatarState::default();
    state.cleared(MessageHandle(9));
    assert_eq!(state.next_step("abc", Instant::now()), None);
}

#[test]
fn the_requests_about_the_avatar_are_taken_and_the_others_given_back() {
    let mut state = AvatarState::default();
    let own = Some(Arc::new(avatar(b"own")));
    let song = Some(Arc::new(avatar(b"song")));
    assert!(state.take(TeamspeakRequest::SetAvatar(own)).is_none());
    assert!(state.take(TeamspeakRequest::SetSongAvatar(song)).is_none());
    assert!(state.is_wanted(&avatar(b"song")));
    assert!(state.take(TeamspeakRequest::SetSongAvatar(None)).is_none());
    assert!(state.is_wanted(&avatar(b"own")));
    let other = TeamspeakRequest::SetNickname("bot".into());
    assert!(matches!(
        state.take(other),
        Some(TeamspeakRequest::SetNickname(name)) if name == "bot"
    ));
}

#[test]
fn only_one_upload_runs_and_its_end_brings_the_next_step() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    ready(&mut state, b"a");
    let (id, _) = upload(&mut state, "", now);
    ready(&mut state, b"b");
    assert_eq!(state.next_step("", now), None);

    let ended = state.upload_ended(id).unwrap();
    assert!(!state.is_wanted(&ended));
    assert_eq!(
        state.next_step("", now),
        Some(Step::Upload(Arc::new(avatar(b"b"))))
    );
}

#[test]
fn an_upload_that_ended_unwanted_is_followed_by_the_wanted_one_even_with_its_hash() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let shown = ready(&mut state, b"shown");
    ready(&mut state, b"other");
    let (id, _) = upload(&mut state, &shown, now);
    ready(&mut state, b"shown");

    state.upload_ended(id).unwrap();

    assert_eq!(
        state.next_step(&shown, now),
        Some(Step::Upload(Arc::new(avatar(b"shown"))))
    );
}

#[test]
fn a_shown_upload_is_not_uploaded_again() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let hash = ready(&mut state, b"a");
    let (id, _) = upload(&mut state, "", now);
    let ended = state.upload_ended(id).unwrap();
    assert!(state.is_wanted(&ended));
    state.shown(&ended.hash, MessageHandle(3));
    assert_eq!(state.next_step(&hash, now), None);
}

#[test]
fn nothing_wanted_during_an_upload_waits_for_its_end_then_clears() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    ready(&mut state, b"a");
    let (id, _) = upload(&mut state, "", now);
    state.set(None);
    assert_eq!(state.next_step("", now), None);

    let ended = state.upload_ended(id).unwrap();
    assert!(!state.is_wanted(&ended));
    assert_eq!(state.next_step("", now), None);
    assert_eq!(state.next_step("abc", now), Some(Step::Clear));
}

#[test]
fn an_old_upload_id_ends_nothing() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    ready(&mut state, b"a");
    let (id, _) = upload(&mut state, "", now);
    let old = FiletransferHandle(id.0.wrapping_sub(1));
    assert_eq!(state.to_send(old), None);
    assert_eq!(state.upload_ended(old), None);
    assert!(state.to_send(id).is_some());
}

#[test]
fn a_refused_upload_ends_and_another_refusal_does_not() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    ready(&mut state, b"a");
    let (id, command) = upload(&mut state, "", now);
    assert_eq!(state.refused(MessageHandle(command.0 + 1)), None);
    assert!(state.to_send(id).is_some());
    assert!(state.refused(command).is_some());
    assert_eq!(state.to_send(id), None);
}

#[test]
fn after_a_lost_connection_the_avatar_is_uploaded_again() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let hash = ready(&mut state, b"a");
    upload(&mut state, "", now);
    state.connection_lost();
    assert_eq!(
        state.next_step(&hash, now),
        Some(Step::Upload(Arc::new(avatar(b"a"))))
    );
}

#[test]
fn an_upload_without_an_end_is_given_up() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    ready(&mut state, b"a");
    let (id, _) = upload(&mut state, "", now);
    assert_eq!(state.next_step("", now + UPLOAD_GIVE_UP / 2), None);
    assert!(state.next_step("", now + UPLOAD_GIVE_UP).is_some());
    assert_eq!(state.to_send(id), None);
}

#[tokio::test]
async fn a_large_image_becomes_a_jpeg_that_fits_300_pixels() {
    let dir = tempfile::tempdir().unwrap();
    let path = image(&dir, "640x360");
    let avatar = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    assert_eq!(dimensions(&dir, &avatar.image), "mjpeg,300,169,yuvj420p");
}

#[tokio::test]
async fn a_small_image_keeps_its_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = image(&dir, "120x80");
    let avatar = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    assert_eq!(dimensions(&dir, &avatar.image), "mjpeg,120,80,yuvj420p");
}

#[tokio::test]
async fn a_transparent_image_becomes_a_png_that_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = drawn(&dir, "color=c=red@0.5:s=400x200,format=rgba");
    let avatar = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    assert_eq!(dimensions(&dir, &avatar.image), "png,300,150,rgba");
}

#[tokio::test]
async fn an_opaque_image_with_an_alpha_channel_stays_a_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    let path = drawn(&dir, "color=c=red:s=400x200,format=rgba");
    let avatar = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    assert_eq!(dimensions(&dir, &avatar.image), "mjpeg,300,150,yuvj420p");
}

#[tokio::test]
async fn the_same_image_gives_the_same_hash() {
    let dir = tempfile::tempdir().unwrap();
    let path = image(&dir, "320x240");
    let first = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    let second = load_image(Path::new("ffmpeg"), &path).await.unwrap();
    assert_eq!(first.hash, second.hash);
}

#[tokio::test]
async fn text_is_not_an_image_and_ffmpeg_says_why() {
    let err = make_avatar(Path::new("ffmpeg"), b"not an image".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("ffmpeg could not read the image (exit status: "),
        "{err}"
    );
    assert!(err.contains("Invalid data"), "{err}");
}

#[tokio::test]
async fn a_missing_file_names_its_path() {
    let err = load_image(Path::new("ffmpeg"), Path::new("/nonexistent/avatar.png"))
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").starts_with("cannot read /nonexistent/avatar.png:"),
        "{err:#}"
    );
}

#[tokio::test]
async fn an_image_over_20_mb_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.png");
    File::create(&path)
        .unwrap()
        .set_len(20 * 1024 * 1024 + 1)
        .unwrap();
    let err = load_image(Path::new("ffmpeg"), &path).await.unwrap_err();
    assert!(format!("{err:#}").ends_with("larger than 20 MB"), "{err:#}");
}

#[tokio::test]
async fn a_missing_ffmpeg_is_named() {
    let err = make_avatar(Path::new("/nonexistent/ffmpeg"), b"x".to_vec())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "/nonexistent/ffmpeg does not start");
}

#[tokio::test]
async fn an_image_of_more_than_50_megapixels_is_not_decoded() {
    let dir = tempfile::tempdir().unwrap();
    let path = drawn(&dir, "color=c=black:s=10000x6000");
    let err = make_avatar(Path::new("ffmpeg"), std::fs::read(path).unwrap())
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(err, "larger than 50 megapixels");
    let dir = tempfile::tempdir().unwrap();
    let path = drawn(&dir, "color=c=black:s=8000x6000");
    let made = make_avatar(Path::new("ffmpeg"), std::fs::read(path).unwrap()).await;
    assert!(made.is_ok(), "{made:?}");
}

#[test]
fn a_refused_hash_is_undone_and_tried_again_by_the_next_step() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    let (id, _) = upload(&mut state, "old", now);
    let ended = state.upload_ended(id).unwrap();
    state.shown(&ended.hash, MessageHandle(40));
    assert_eq!(state.next_step("old", now), None);
    assert_eq!(state.refused(MessageHandle(41)), None);
    assert_eq!(state.next_step("old", now), None);
    assert_eq!(state.refused(MessageHandle(40)), None);
    assert_eq!(
        state.next_step("old", now),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
    assert_eq!(own, ended.hash);
}

#[test]
fn a_refused_hash_the_server_already_had_is_uploaded_again() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    let (id, _) = upload(&mut state, "old", now);
    let ended = state.upload_ended(id).unwrap();
    state.shown(&ended.hash, MessageHandle(42));
    state.refused(MessageHandle(42));
    assert_eq!(
        state.next_step(&own, now),
        Some(Step::Upload(Arc::new(avatar(b"own"))))
    );
}

#[test]
fn a_refused_clear_is_undone() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    state.cleared(MessageHandle(43));
    assert_eq!(state.next_step("abc", now), None);
    assert_eq!(state.refused(MessageHandle(43)), None);
    assert_eq!(state.next_step("abc", now), Some(Step::Clear));
}

#[test]
fn a_refused_clear_keeps_the_avatar_the_server_has() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    state.cleared(MessageHandle(44));
    assert_eq!(state.refused(MessageHandle(44)), None);
    assert_eq!(state.next_step(&own, now), None);
}

#[test]
fn after_a_lost_connection_a_refusal_with_the_number_of_an_old_hash_ends_the_upload() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    state.shown(&own, MessageHandle(5));
    state.connection_lost();
    let Some(Step::Upload(avatar)) = state.next_step("", now) else {
        panic!("no upload");
    };
    let id = state.new_id();
    state.uploading(id, MessageHandle(5), avatar, now);
    assert!(state.refused(MessageHandle(5)).is_some());
}

#[test]
fn a_refused_hash_leaves_the_next_upload_running() {
    let mut state = AvatarState::default();
    let now = Instant::now();
    let own = ready(&mut state, b"own");
    state.shown(&own, MessageHandle(6));
    state.set_song(Some(Arc::new(avatar(b"song"))));
    let (id, command) = upload(&mut state, "old", now);
    assert_eq!(state.refused(MessageHandle(6)), None);
    assert!(state.to_send(id).is_some());
    assert!(state.refused(command).is_some());
}
