//! The bot's avatar. ffmpeg makes a small JPEG or PNG of the image in `teamspeak.avatar`,
//! the client uploads it over the file transfer port of the server and then sets its MD5
//! hash, which tells the TeamSpeak clients to fetch it.
//!
//! The picture of the song that plays, when the bot is asked for it, is shown over
//! `teamspeak.avatar` until the music ends, see `AvatarState::set_song`.
//!
//! Making and uploading take time, so both run as tasks of `AvatarState` and the client
//! takes their results in its loop, it never waits for them. `AvatarState` decides what
//! to do, the client does it on the connection.

use std::{io, path::Path, process::Stdio, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use md5::{Digest, Md5};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::Command,
    task::{JoinError, JoinSet},
    time::Instant,
};
use tracing::{debug, info, warn};
use tsclientlib::{
    ChannelId, CommandError, Error as ClientError, FileUploadResult, FiletransferHandle,
    MessageHandle, OutCommandExt, TsError,
    messages::c2s::{OutInitUploadMessage, OutInitUploadPart},
    prelude::M2BClientUpdateExt,
};

use super::{
    Client,
    request::{Sent, TeamspeakRequest},
};
use crate::process::{TermOnDrop, lower_priority};

/// The longer side of the avatar in pixels, TeamSpeak clients show it at most this large.
const SIZE: u32 = 300;
/// A larger image is not read. A photo straight from a camera is about 10 MB.
const MAX_IMAGE: u64 = 20 * 1024 * 1024;
/// A larger image is not decoded, a small file may say it is huge and take gigabytes.
/// A photo of 48 megapixels still fits, ffmpeg counts a few more for its rows.
const MAX_PIXELS: u32 = 50_000_000;
/// What ffmpeg says of an image over `MAX_PIXELS`.
const TOO_MANY_PIXELS: &str = "exceeds specified max pixel count";
/// How long ffmpeg may take for one image.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long sending may take, from the open connection to the server closing it.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an upload may take in all. Connecting to a port behind a firewall that drops
/// the packets fails only after about two minutes, the send has `SEND_TIMEOUT` after that.
pub const UPLOAD_GIVE_UP: Duration = Duration::from_secs(3 * 60);
/// The name the server stores the avatar under, it adds the bot's identity itself.
const AVATAR_FILE: &str = "/avatar";

/// The image the bot shows, as uploaded.
#[derive(Debug, PartialEq, Eq)]
pub struct Avatar {
    /// A JPEG or a PNG.
    pub(super) image: Vec<u8>,
    /// MD5 of `image` in lowercase hex, as TeamSpeak clients set it.
    pub(super) hash: String,
}

impl Avatar {
    pub fn new(image: Vec<u8>) -> Self {
        let hash = Md5::digest(&image)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self { image, hash }
    }
}

/// What the client wants on the server.
#[derive(Debug, Clone)]
enum Wanted {
    /// No `teamspeak.avatar`, an avatar on the server is cleared.
    Nothing,
    /// Being made, or it could not be made: whatever is on the server stays.
    Keep,
    Ready(Arc<Avatar>),
}

/// What the client does next on the server.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Clear,
    Upload(Arc<Avatar>),
}

/// An upload the server was asked for.
#[derive(Debug)]
struct Upload {
    id: FiletransferHandle,
    /// The `ftinitupload` command, its refusal ends the upload.
    command: MessageHandle,
    avatar: Arc<Avatar>,
    started: Instant,
}

/// A task of the avatar is done.
#[derive(Debug)]
pub enum AvatarDone {
    /// The avatar was made of the image of load number `load`.
    Loaded {
        load: u64,
        result: anyhow::Result<Avatar>,
    },
    /// Upload `id` was sent.
    Sent {
        id: FiletransferHandle,
        result: io::Result<()>,
    },
}

/// The client's part of the avatar: what it wants, the upload in progress and the tasks.
/// A hash the client set, empty when it cleared the avatar.
#[derive(Debug)]
struct LastSet {
    hash: String,
    /// The command that set it, its refusal undoes it, see `refused`.
    command: MessageHandle,
}

#[derive(Debug)]
pub struct AvatarState {
    /// From `teamspeak.avatar`.
    wanted: Wanted,
    /// The picture of the song, shown over `wanted` while it is `Some`.
    song: Option<Arc<Avatar>>,
    /// The hash the client set last. The server tells it back a moment later, until then
    /// the book still has the one before, see `next_step`.
    last_set: Option<LastSet>,
    /// One at a time: all go to the same file on the server, a second one could finish
    /// first and leave the older image under the newer hash.
    upload: Option<Upload>,
    /// An upload ended without its hash set, the server's file may hold another image than
    /// its hash says. The next one is uploaded even when the server has its hash.
    overwritten: bool,
    /// The ID of the next upload. tsclientlib counts its own uploads apart, the bot never
    /// starts one through it.
    next_id: u16,
    /// Counts the loads, the result of an older one is dropped.
    loads: u64,
    /// Dropped with the client, which stops ffmpeg and the sending.
    tasks: JoinSet<AvatarDone>,
}

impl Default for AvatarState {
    fn default() -> Self {
        Self {
            wanted: Wanted::Nothing,
            song: None,
            last_set: None,
            upload: None,
            overwritten: false,
            next_id: 0,
            loads: 0,
            tasks: JoinSet::new(),
        }
    }
}

impl AvatarState {
    /// The next task that is done. Never ready while none runs, so it fits `select!`.
    pub async fn next_done(&mut self) -> Result<AvatarDone, JoinError> {
        match self.tasks.join_next().await {
            Some(done) => done,
            None => std::future::pending().await,
        }
    }

    /// The avatar made elsewhere, `None` for none. A load still running is dropped.
    pub fn set(&mut self, avatar: Option<Arc<Avatar>>) {
        self.loads += 1;
        self.wanted = match avatar {
            Some(avatar) => Wanted::Ready(avatar),
            None => Wanted::Nothing,
        };
    }

    /// Takes the requests about the avatar, any other is given back. The client then
    /// brings the server in line, see `Client::sync_avatar`.
    pub fn take(&mut self, request: TeamspeakRequest) -> Option<TeamspeakRequest> {
        match request {
            TeamspeakRequest::SetAvatar(avatar) => self.set(avatar),
            TeamspeakRequest::SetSongAvatar(avatar) => self.set_song(avatar),
            request => return Some(request),
        }
        None
    }

    /// The picture of the song that plays, shown over `teamspeak.avatar`. `None` shows
    /// `teamspeak.avatar` again. An avatar kept while `teamspeak.avatar` is made, or
    /// because it could not be made, is gone once a picture replaces it: the server is
    /// cleared after the song unless `teamspeak.avatar` is ready by then.
    pub fn set_song(&mut self, avatar: Option<Arc<Avatar>>) {
        if avatar.is_some() && matches!(self.wanted, Wanted::Keep) {
            self.wanted = Wanted::Nothing;
        }
        self.song = avatar;
    }

    /// What the server should show: the picture of the song over `teamspeak.avatar`.
    fn target(&self) -> Wanted {
        self.song
            .clone()
            .map_or_else(|| self.wanted.clone(), Wanted::Ready)
    }

    /// Whether `avatar` is the picture of the song, not `teamspeak.avatar`.
    fn is_song(&self, avatar: &Avatar) -> bool {
        self.song
            .as_ref()
            .is_some_and(|song| song.hash == avatar.hash)
    }

    /// A new load starts, whatever is on the server stays until it is done. Returns its
    /// number for `loaded`.
    pub fn start_load(&mut self) -> u64 {
        self.loads += 1;
        self.wanted = Wanted::Keep;
        self.loads
    }

    /// The result of load `load`, `false` for an older one, which is dropped.
    pub fn loaded(&mut self, load: u64, avatar: Avatar) -> bool {
        if load != self.loads {
            return false;
        }
        self.wanted = Wanted::Ready(Arc::new(avatar));
        true
    }

    pub fn is_current(&self, load: u64) -> bool {
        load == self.loads
    }

    /// What to do while the book says the server has the avatar `on_server`, empty for
    /// none. The hash the client set last counts until the book has it too. Nothing while
    /// an upload runs: the end of it brings the next step. An upload that took longer
    /// than `UPLOAD_GIVE_UP` is given up.
    pub fn next_step(&mut self, on_server: &str, now: Instant) -> Option<Step> {
        if let Some(upload) = &self.upload {
            if now.saturating_duration_since(upload.started) < UPLOAD_GIVE_UP {
                return None;
            }
            warn!(
                "the upload of the avatar did not end in {} s, given up",
                UPLOAD_GIVE_UP.as_secs()
            );
            self.upload = None;
            self.overwritten = true;
        }
        self.last_set.take_if(|set| set.hash == on_server);
        let on_server = self.last_set.as_ref().map_or(on_server, |set| &set.hash);
        match self.target() {
            Wanted::Keep => None,
            Wanted::Nothing if on_server.is_empty() => None,
            Wanted::Nothing => Some(Step::Clear),
            Wanted::Ready(avatar) if avatar.hash == on_server && !self.overwritten => None,
            Wanted::Ready(avatar) => Some(Step::Upload(avatar)),
        }
    }

    /// The ID for the next upload.
    pub fn new_id(&mut self) -> FiletransferHandle {
        let id = FiletransferHandle(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    /// The server was asked for upload `id` of `avatar` with `command`.
    pub fn uploading(
        &mut self,
        id: FiletransferHandle,
        command: MessageHandle,
        avatar: Arc<Avatar>,
        now: Instant,
    ) {
        self.upload = Some(Upload {
            id,
            command,
            avatar,
            started: now,
        });
    }

    /// The avatar of upload `id`, when the bot still waits for it.
    pub fn to_send(&self, id: FiletransferHandle) -> Option<Arc<Avatar>> {
        let upload = self.upload.as_ref().filter(|upload| upload.id == id)?;
        Some(Arc::clone(&upload.avatar))
    }

    /// Upload `id` ended, its avatar is returned when the bot waited for it. Until the
    /// client calls `shown`, the server's file counts as overwritten.
    pub fn upload_ended(&mut self, id: FiletransferHandle) -> Option<Arc<Avatar>> {
        let upload = self.upload.take_if(|upload| upload.id == id)?;
        self.overwritten = true;
        Some(upload.avatar)
    }

    /// The server refused `command`. When it was the one that started the upload, that
    /// upload ended and its avatar is returned. When it set or cleared the hash, the server
    /// keeps the one it had, and after a refused hash its file holds an image of another.
    /// The next song, reload or reconnect tries again, not at once: a missing permission
    /// would repeat it endlessly.
    pub fn refused(&mut self, command: MessageHandle) -> Option<Arc<Avatar>> {
        if let Some(set) = self.last_set.take_if(|set| set.command == command) {
            if !set.hash.is_empty() {
                self.overwritten = true;
            }
            return None;
        }
        let upload = self.upload.take_if(|upload| upload.command == command)?;
        Some(upload.avatar)
    }

    /// `command` set the hash of the uploaded avatar, the server's file and hash agree
    /// unless it is refused.
    pub fn shown(&mut self, hash: &str, command: MessageHandle) {
        self.overwritten = false;
        self.last_set = Some(LastSet {
            hash: hash.to_owned(),
            command,
        });
    }

    /// `command` cleared the avatar.
    pub fn cleared(&mut self, command: MessageHandle) {
        self.last_set = Some(LastSet {
            hash: String::new(),
            command,
        });
    }

    /// Whether `avatar` is still the one wanted.
    pub fn is_wanted(&self, avatar: &Avatar) -> bool {
        matches!(self.target(), Wanted::Ready(wanted) if wanted.hash == avatar.hash)
    }

    /// The upload of the old connection is gone with it, maybe halfway. The new one numbers
    /// its commands from the start again, so a refusal could match the old `last_set`.
    pub fn connection_lost(&mut self) {
        if self.upload.take().is_some() {
            self.overwritten = true;
        }
        self.last_set = None;
    }
}

impl Client {
    /// Makes the avatar of `teamspeak.avatar` at the start. After a reload the bot makes it
    /// while it checks the new config and sends it with `TeamspeakRequest::SetAvatar`.
    pub(super) fn load_avatar(&mut self) {
        let Some(path) = self.applied.teamspeak.avatar.clone() else {
            return;
        };
        let load = self.avatar.start_load();
        let ffmpeg = self.applied.paths.ffmpeg_path.clone();
        // The task owns what it needs, it outlives this call.
        self.avatar.tasks.spawn(async move {
            let result = load_image(&ffmpeg, &path).await;
            AvatarDone::Loaded { load, result }
        });
    }

    /// Brings the avatar on the server in line with the wanted one. Done once connected,
    /// when the wanted one changes and when an upload ends.
    pub(super) fn sync_avatar(&mut self) {
        if self.home.is_none() {
            return;
        }
        let Ok(state) = self.connection.get_state() else {
            return;
        };
        let Some(bot) = state.clients.get(&state.own_client) else {
            return;
        };
        match self.avatar.next_step(&bot.avatar_hash, Instant::now()) {
            None => {}
            Some(Step::Clear) => {
                let sent = state
                    .client_update()
                    .set_avatar_hash("")
                    .send_with_result(&mut self.connection);
                match sent {
                    Ok(handle) => {
                        self.avatar.cleared(handle);
                        self.track(Some(Sent::new(handle, "clearing the avatar")));
                    }
                    Err(err) => warn!("could not clear the avatar: {err}"),
                }
            }
            Some(Step::Upload(avatar)) => self.upload_avatar(avatar),
        }
    }

    fn upload_avatar(&mut self, avatar: Arc<Avatar>) {
        let id = self.avatar.new_id();
        let sent = OutInitUploadMessage::new(&mut std::iter::once(OutInitUploadPart {
            client_filetransfer_id: id.0,
            name: AVATAR_FILE.into(),
            channel_id: ChannelId(0),
            channel_password: "".into(),
            size: avatar.image.len() as u64,
            overwrite: true,
            resume: false,
            protocol: 1,
        }))
        .send_with_result(&mut self.connection);
        match sent {
            Ok(command) => {
                debug!("uploading the avatar, {} bytes", avatar.image.len());
                self.track(Some(Sent::new(command, "uploading the avatar")));
                self.avatar.uploading(id, command, avatar, Instant::now());
            }
            Err(err) => warn!("could not upload the avatar: {err}"),
        }
    }

    /// The server opened the connection for upload `id`.
    pub(super) fn avatar_upload_open(&mut self, id: FiletransferHandle, open: FileUploadResult) {
        let Some(avatar) = self.avatar.to_send(id) else {
            debug!("the server opened an upload the bot no longer waits for");
            return;
        };
        // Sending takes a while on a slow link. As a task the 20 ms audio clock and the
        // events of the connection go on meanwhile.
        self.avatar.tasks.spawn(async move {
            let result = send(open.stream, &avatar.image).await;
            AvatarDone::Sent { id, result }
        });
    }

    /// The server ended upload `id` with a status, or the connection for it failed.
    /// tsclientlib reports every status as a failure, `file_transfer_complete` too.
    pub(super) fn avatar_upload_failed(&mut self, id: FiletransferHandle, err: &ClientError) {
        if let ClientError::CommandError(CommandError {
            error: TsError::FileTransferComplete,
            ..
        }) = err
        {
            debug!("the server says the upload of the avatar is complete");
            return;
        }
        let Some(avatar) = self.avatar.upload_ended(id) else {
            return;
        };
        let reason = match err {
            ClientError::FiletransferIo(_) => format!(
                "{err}, the bot needs the file transfer port of the server (TCP 30033 by default)"
            ),
            _ => err.to_string(),
        };
        self.avatar_not_uploaded(&avatar, &reason);
    }

    /// The server refused `command`, which may have started the upload. `command_done`
    /// logged why.
    pub(super) fn avatar_refused(&mut self, command: MessageHandle) {
        if let Some(avatar) = self.avatar.refused(command)
            && !self.avatar.is_wanted(&avatar)
        {
            self.sync_avatar();
        }
    }

    /// A task of the avatar is done.
    pub(super) fn avatar_done(&mut self, done: Result<AvatarDone, JoinError>) {
        let done = match done {
            Ok(done) => done,
            Err(err) => {
                warn!("a task of the avatar failed: {err}");
                return;
            }
        };
        match done {
            AvatarDone::Loaded { load, .. } if !self.avatar.is_current(load) => {
                debug!("an older avatar was made, dropped");
            }
            AvatarDone::Loaded {
                load,
                result: Ok(avatar),
            } => {
                debug!("avatar made, {} bytes", avatar.image.len());
                self.avatar.loaded(load, avatar);
                self.sync_avatar();
            }
            AvatarDone::Loaded {
                result: Err(err), ..
            } => warn!("teamspeak.avatar: {err:#}, the bot keeps the avatar it has"),
            AvatarDone::Sent { id, result } => self.avatar_sent(id, result),
        }
    }

    /// Upload `id` was sent: its hash is set when it is still wanted, else the next step
    /// follows.
    fn avatar_sent(&mut self, id: FiletransferHandle, result: io::Result<()>) {
        let Some(avatar) = self.avatar.upload_ended(id) else {
            debug!("an upload the bot no longer waits for ended");
            return;
        };
        if let Err(err) = result {
            self.avatar_not_uploaded(&avatar, &err.to_string());
            return;
        }
        if !self.avatar.is_wanted(&avatar) {
            debug!("an avatar no longer wanted was uploaded");
            self.sync_avatar();
            return;
        }
        let Ok(state) = self.connection.get_state() else {
            debug!("the avatar was uploaded as the connection ended, it is uploaded again");
            return;
        };
        let sent = state
            .client_update()
            .set_avatar_hash(&avatar.hash)
            .send_with_result(&mut self.connection);
        match sent {
            Ok(handle) => {
                // Every song may have its own, the log names only `teamspeak.avatar`.
                if self.avatar.is_song(&avatar) {
                    debug!("the picture of the song uploaded");
                } else {
                    info!("avatar uploaded");
                }
                self.avatar.shown(&avatar.hash, handle);
                self.track(Some(Sent::new(handle, "setting the avatar")));
            }
            Err(err) => warn!("could not set the avatar: {err}"),
        }
    }

    /// An upload failed. The wanted avatar is tried again at the next reconnect or reload,
    /// or with the next song, not at once, a lasting problem would repeat it endlessly.
    /// One no longer wanted gives way to the next step.
    fn avatar_not_uploaded(&mut self, avatar: &Avatar, reason: &str) {
        if self.avatar.is_song(avatar) {
            warn!("could not upload the picture of the song: {reason}. The next song tries again");
        } else if self.avatar.is_wanted(avatar) {
            warn!(
                "could not upload the avatar: {reason}. The bot tries again at the next \
                 reconnect or reload"
            );
        } else {
            debug!("the upload of an avatar no longer wanted failed: {reason}");
            self.sync_avatar();
        }
    }
}

/// Reads the image at `path` and makes the avatar of it.
pub async fn load_image(ffmpeg: &Path, path: &Path) -> anyhow::Result<Avatar> {
    let image = read(path)
        .await
        .with_context(|| format!("cannot read {}", path.display()))?;
    make_avatar(ffmpeg, image).await
}

async fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = tokio::fs::File::open(path).await?;
    let size = file.metadata().await?.len();
    if size > MAX_IMAGE {
        bail!("larger than {} MB", MAX_IMAGE / 1024 / 1024);
    }
    // At most `MAX_IMAGE`, checked above.
    let mut image = Vec::with_capacity(size as usize);
    // `take` keeps the limit for a file that grows while it is read.
    file.take(MAX_IMAGE).read_to_end(&mut image).await?;
    Ok(image)
}

/// The avatar of `image`, scaled down to fit `SIZE` x `SIZE`, a smaller one keeps its
/// size. A JPEG, or a PNG when the image has transparent parts, which a JPEG would turn
/// black. ffmpeg reads the image from its stdin, so the same works for an image that is
/// not a file.
pub async fn make_avatar(ffmpeg: &Path, image: Vec<u8>) -> anyhow::Result<Avatar> {
    let scale =
        format!("scale='min({SIZE},iw)':'min({SIZE},ih)':force_original_aspect_ratio=decrease");
    let alpha_filter = format!("{scale},format=rgba,alphaextract");
    let alpha = run_ffmpeg(
        ffmpeg,
        &image,
        &["-vf", &alpha_filter, "-f", "rawvideo", "-pix_fmt", "gray"],
    )
    .await?;
    let transparent = alpha.iter().any(|&level| level < u8::MAX);
    let made = if transparent {
        let filter = format!("{scale},format=rgba");
        run_ffmpeg(
            ffmpeg,
            &image,
            &["-vf", &filter, "-c:v", "png", "-f", "image2pipe"],
        )
        .await?
    } else {
        let filter = format!("{scale},format=yuvj420p");
        let encode = [
            "-vf",
            &filter,
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-f",
            "image2pipe",
        ];
        run_ffmpeg(ffmpeg, &image, &encode).await?
    };
    Ok(Avatar::new(made))
}

/// The first frame of `image` through ffmpeg with `output`, the options of its output.
async fn run_ffmpeg(ffmpeg: &Path, image: &[u8], output: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new(ffmpeg);
    command
        .args(["-hide_banner", "-loglevel", "error"])
        // The image may come from anyone, as defense in depth ffmpeg opens nothing else.
        .args(["-protocol_whitelist", "fd,pipe", "-max_pixels"])
        .arg(MAX_PIXELS.to_string())
        .args(["-i", "pipe:0"])
        .args(["-frames:v", "1"])
        .args(output)
        .arg("pipe:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    lower_priority(command.as_std_mut());
    let mut child = command
        .spawn()
        .with_context(|| format!("{} does not start", ffmpeg.display()))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut child = TermOnDrop::new(child);
    // Written and read at once: ffmpeg may start writing before it has read all, and with
    // both pipes full each side would wait for the other.
    let write = async move {
        // ffmpeg may stop reading early, at a broken image, the error then is its own.
        let _ = stdin.write_all(image).await;
    };
    let run = async { tokio::join!(write, child.output()).1 };
    let output = tokio::time::timeout(CONVERT_TIMEOUT, run)
        .await
        .context("ffmpeg took too long")?
        .context("cannot read the output of ffmpeg")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr.lines().rfind(|line| !line.trim().is_empty());
    if stderr.contains(TOO_MANY_PIXELS) {
        bail!("larger than {} megapixels", MAX_PIXELS / 1_000_000);
    }
    if !output.status.success() {
        bail!(
            "ffmpeg could not read the image ({}): {}",
            output.status,
            reason.unwrap_or("no reason given")
        );
    }
    if output.stdout.is_empty() {
        bail!("ffmpeg made no image of it");
    }
    Ok(output.stdout)
}

/// Sends `image` over the connection the server opened, then waits for the server to
/// close it: the file is complete only then.
async fn send(mut stream: TcpStream, image: &[u8]) -> io::Result<()> {
    let sending = async {
        stream.write_all(image).await?;
        stream.flush().await?;
        let mut rest = [0; 64];
        while stream.read(&mut rest).await? > 0 {}
        Ok(())
    };
    tokio::time::timeout(SEND_TIMEOUT, sending)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the server did not take the file in {} s",
                    SEND_TIMEOUT.as_secs()
                ),
            )
        })?
}
