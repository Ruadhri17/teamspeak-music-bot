use std::{
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use tempfile::TempDir;
use tokio::time::Instant;
use tsclientlib::{FiletransferHandle, MessageHandle};

use crate::teamspeak::avatar::{Avatar, AvatarState, Step, UPLOAD_GIVE_UP, convert, load_image};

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
    state.shown();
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
    let err = convert(Path::new("ffmpeg"), b"not an image".to_vec())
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
    let err = convert(Path::new("/nonexistent/ffmpeg"), b"x".to_vec())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "/nonexistent/ffmpeg does not start");
}
