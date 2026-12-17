//! `yt-dlp` as a process, shared by the sources it serves (YouTube, SoundCloud, Twitch): the
//! options of every run, a lookup that prints JSON, and a stream of the audio on stdout.
//! Arguments are separate, `--` goes before the target. A stream runs in a directory of
//! its own, removed after the run: `yt-dlp` writes the fragments of an HLS stream to its
//! working directory, and a stopped run leaves the last one behind.

#[cfg(test)]
use std::cell::Cell;
use std::{
    fs::Permissions,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, ChildStdout, ExitStatus, Stdio},
    sync::{
        Arc,
        mpsc::{self as sync_mpsc, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use rustix::process::Signal;
use tempfile::TempDir;
use tokio::process::Command;
use tracing::{Span, debug, warn};

use crate::{
    audio::{AudioInput, read_tail_with},
    process::{self, Collected, Stopper, TermOnDrop},
    secrets::Proxy,
    sources::cookies::CookieCopy,
};

/// How long a lookup may take, unless the source gives it more.
pub(super) const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// A lookup that prints everything at its end.
pub(super) const LOOKUP: Limits = Limits::at_once(LOOKUP_TIMEOUT);
/// For a run that prints its own lines of JSON (`--print`) instead of everything
/// `yt-dlp` knows: about 130 bytes for a track instead of 6 KB. A field it does not have is
/// `null`, and `--simulate` keeps it from checking a stream it would not download.
pub(super) const PRINTING: [&str; 3] = ["--simulate", "--output-na-placeholder", "null"];

/// The exit code of a run that reached `--max-downloads`, see `YtDlp::stops_after_first`.
const MAX_DOWNLOADS_REACHED: i32 = 101;

/// How long a run may take: in all, and without printing anything.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) total: Duration,
    /// For a run that prints as it goes, a long silence is a stall.
    pub(super) silence: Duration,
}

impl Limits {
    /// For a run that prints everything at its end.
    pub(super) const fn at_once(total: Duration) -> Self {
        Self {
            total,
            silence: total,
        }
    }
}

/// Seconds `yt-dlp` waits for a silent connection while streaming before it gives up,
/// so a stalled stream ends (and is retried or fails) instead of playing silence forever.
const STREAM_SOCKET_TIMEOUT: &str = "20";
/// The same limit for the ffmpeg that `yt-dlp` runs to download a live stream (HLS), in
/// microseconds. The socket timeout does not reach it, without this a stalled live
/// stream would wait forever.
const FFMPEG_INPUT_TIMEOUT: &str = "ffmpeg_i:-rw_timeout 20000000";
/// How long one attempt may take to send its first byte. The socket timeout covers one
/// request, not the whole run: `yt-dlp` retries on its own and can wait for minutes.
const START_TIMEOUTS: StartTimeouts = StartTimeouts {
    // The YouTube defaults with the cookies took about 32 s on a small VPS.
    usual: Duration::from_secs(60),
    // The preferred clients start in 3 to 8 s there, through a proxy too.
    quick: Duration::from_secs(20),
};
const _: () = assert!(START_TIMEOUTS.quick.as_secs() < START_TIMEOUTS.usual.as_secs());

/// The start timeouts of a stream, see `YtDlp::starts_quickly`.
#[derive(Debug, Clone, Copy)]
pub(super) struct StartTimeouts {
    pub(super) usual: Duration,
    pub(super) quick: Duration,
}

#[cfg(test)]
thread_local! {
    /// The start timeouts of the streams opened on this thread, and the silence of its
    /// lookups, see `silence`. Short, so the tests of a stalled run are quick. The tests
    /// that run the real `yt-dlp` need the real ones, see `use_real_timeouts`.
    static TEST_START_TIMEOUTS: Cell<StartTimeouts> = const {
        Cell::new(StartTimeouts {
            usual: Duration::from_millis(500),
            quick: Duration::from_millis(500),
        })
    };
    static TEST_SILENCE: Cell<Duration> = const { Cell::new(Duration::from_millis(500)) };
}

/// Runs started on this thread from now on wait as long as the bot.
#[cfg(test)]
pub(crate) fn use_real_timeouts() {
    TEST_START_TIMEOUTS.set(START_TIMEOUTS);
    TEST_SILENCE.set(LOOKUP_TIMEOUT);
}

/// Streams opened on this thread from now on start within `timeouts`.
#[cfg(test)]
pub(super) fn use_start_timeouts(timeouts: StartTimeouts) {
    TEST_START_TIMEOUTS.set(timeouts);
}

fn start_timeouts() -> StartTimeouts {
    #[cfg(test)]
    return TEST_START_TIMEOUTS.get();
    #[cfg(not(test))]
    START_TIMEOUTS
}

/// How long a lookup that prints as it goes may print nothing before it has stalled.
pub(super) fn silence() -> Duration {
    #[cfg(test)]
    return TEST_SILENCE.get();
    #[cfg(not(test))]
    LOOKUP_TIMEOUT
}

/// Where `yt-dlp` looks for a proxy (`urllib.request.getproxies`), `all` covers every
/// scheme, the other two win over an inherited value for their scheme.
const PROXY_VARIABLES: [&str; 3] = ["all_proxy", "https_proxy", "http_proxy"];

/// A `yt-dlp` run before it starts. Sources add their own options to `command`, then
/// `output` or `stream` add `--` and the target.
pub(super) struct YtDlp {
    pub(super) command: std::process::Command,
    /// Keep it until the process has exited, dropping it removes the file.
    pub(super) cookies: Option<CookieCopy>,
    /// Its URL and password are taken out of the error output before it is logged.
    proxy: Option<Proxy>,
    /// A stream that starts from this JSON instead of its URL, see `load_info`.
    info: Option<Arc<str>>,
    /// See `starts_quickly`.
    quick: bool,
    /// Ends after its first entry that passes, see `stops_after_first`.
    stops_after_first: bool,
}

/// Why a run gave no output. Never shown on the chat as it is, each source turns it into
/// its own error.
#[derive(Debug)]
pub(super) enum RunError<E> {
    Spawn(io::Error),
    /// `stdout` holds the whole lines it printed before it was stopped.
    Timeout {
        stdout: Vec<u8>,
    },
    /// A reason the source recognised in the error output, see `output`.
    Known(E),
    /// `stderr` is redacted, it may go to the log. It holds the warnings of a run created
    /// `with_warnings`. `stdout` is what it printed before it failed: a run of several
    /// targets, or a playlist with an entry it could not read, still prints the others.
    Failed {
        status: ExitStatus,
        stderr: String,
        stdout: Vec<u8>,
    },
}

/// A length in seconds from `yt-dlp`, `None` when it is missing, zero or not a number.
pub(super) fn length(seconds: Option<f64>) -> Option<Duration> {
    Duration::try_from_secs_f64(seconds?)
        .ok()
        .filter(|duration| !duration.is_zero())
}

/// What a run that succeeded printed.
#[derive(Debug)]
pub(super) struct Printed {
    pub(super) stdout: Vec<u8>,
    /// Its error output, redacted. Holds warnings only for a run created `with_warnings`.
    pub(super) warnings: String,
}

impl YtDlp {
    /// The options of every run. Lookups and streams alike, `yt-dlp` and its `deno` run
    /// behind the audio clock.
    pub(super) fn new(path: &Path) -> Self {
        let mut run = Self::with_warnings(path);
        run.command.arg("--no-warnings");
        run
    }

    /// A run whose warnings are read, see `output_with_warnings`. Every other run leaves
    /// them out, they would only fill the log.
    pub(super) fn with_warnings(path: &Path) -> Self {
        let mut command = std::process::Command::new(path);
        // The fake `yt-dlp` of the tests must answer within short limits, on a busy machine
        // the lowest priority starved it past them. `process` tests the lowering itself.
        if !cfg!(test) {
            process::lower_priority(&mut command);
        }
        command.arg("--ignore-config");
        Self {
            command,
            cookies: None,
            proxy: None,
            info: None,
            quick: false,
            stops_after_first: false,
        }
    }

    /// Sends the run through `proxy`. Through the environment, not `--proxy`: the URL may
    /// carry a password, and the arguments of a process are visible to every user (`ps`),
    /// its environment only to the bot's user. The lowercase names win over inherited
    /// uppercase ones, and a `no_proxy` could let the service past the proxy.
    pub(super) fn through(&mut self, proxy: &Proxy) {
        for name in PROXY_VARIABLES {
            self.command.env(name, proxy.expose());
        }
        self.command.env_remove("no_proxy").env_remove("NO_PROXY");
        // `yt-dlp` downloads itself, through the proxy, instead of handing a format to
        // ffmpeg. It still hands live streams to ffmpeg, see `Proxy::reaches_ffmpeg`.
        self.command.args(["--downloader", "native"]);
        self.proxy = Some(proxy.clone());
    }

    /// A stream that starts from `json`, what a lookup printed about the track, instead of
    /// asking for its URL again. Through stdin: its links are signed, they never go to the
    /// arguments of the process or to the disk.
    pub(super) fn load_info(&mut self, json: Arc<str>) {
        self.info = Some(json);
    }

    /// A stream that is cut sooner when it sends nothing, see `START_TIMEOUTS`. Set for
    /// the attempts with the preferred clients, which start fast, so a hang there is not
    /// waited out.
    pub(super) fn starts_quickly(&mut self) {
        self.quick = true;
    }

    /// A lookup of a list that ends after the first entry that passes its `--format`, the
    /// ones before it fail and are told in the error output. `yt-dlp` then exits with
    /// `MAX_DOWNLOADS_REACHED`, which `output` takes as success. A failure of every entry
    /// is logged at debug, the caller knows whether it is one.
    pub(super) fn stops_after_first(&mut self) {
        self.command
            .args(["--ignore-errors", "--max-downloads", "1"]);
        self.stops_after_first = true;
    }

    /// Runs it to the end on `targets` and returns what it printed. The process is
    /// stopped when this is dropped: when `limits` are reached or when the task of the
    /// lookup is aborted. `recognised` finds a reason in the error output that the chat
    /// can be told as it is.
    pub(super) async fn output<E>(
        self,
        targets: &[&str],
        limits: Limits,
        recognised: fn(&str) -> Option<E>,
    ) -> Result<Vec<u8>, RunError<E>> {
        let printed = self
            .output_with_warnings(targets, limits, recognised)
            .await?;
        Ok(printed.stdout)
    }

    /// `output` with the error output of a run that succeeded too, for a run created
    /// `with_warnings`.
    pub(super) async fn output_with_warnings<E>(
        self,
        targets: &[&str],
        limits: Limits,
        recognised: fn(&str) -> Option<E>,
    ) -> Result<Printed, RunError<E>> {
        let YtDlp {
            mut command,
            cookies: _cookies,
            proxy,
            info: _,
            quick: _,
            stops_after_first,
        } = self;
        command
            .arg("--")
            .args(targets)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = TermOnDrop::new(Command::from(command).spawn().map_err(RunError::Spawn)?);

        let collected = child
            .output_within(limits.total, limits.silence)
            .await
            .map_err(RunError::Spawn)?;
        let output = match collected {
            Collected::Done(output) => output,
            Collected::Stopped { mut stdout, stderr } => {
                let stderr = redact(proxy.as_ref(), String::from_utf8_lossy(&stderr).trim());
                let errors = without_warnings(&stderr);
                warn!("yt-dlp lookup took too long, its errors so far: {errors}");
                keep_whole_lines(&mut stdout);
                return Err(RunError::Timeout { stdout });
            }
        };
        let stderr = redact(
            proxy.as_ref(),
            String::from_utf8_lossy(&output.stderr).trim(),
        );
        let stopped_after_first =
            stops_after_first && output.status.code() == Some(MAX_DOWNLOADS_REACHED);
        if output.status.success() || stopped_after_first {
            return Ok(Printed {
                stdout: output.stdout,
                warnings: stderr,
            });
        }
        let status = output.status;
        // A recognised reason is in the error itself, the full output only helps with debugging.
        let errors = without_warnings(&stderr);
        match recognised(&stderr) {
            Some(known) => {
                debug!("yt-dlp lookup failed with {status}: {errors}");
                Err(RunError::Known(known))
            }
            None => {
                if stops_after_first {
                    debug!("yt-dlp lookup failed with {status}: {errors}");
                } else {
                    warn!("yt-dlp lookup failed with {status}: {errors}");
                }
                Err(RunError::Failed {
                    status,
                    stderr,
                    stdout: output.stdout,
                })
            }
        }
    }

    /// Starts writing the audio of `url` to stdout. The process is watched by `stop`:
    /// SIGTERM, so `yt-dlp` still cleans up after itself.
    fn spawn_stream(
        self,
        url: &str,
        format: &str,
        timeouts: StartTimeouts,
        stop: &Stopper,
    ) -> io::Result<Running> {
        let YtDlp {
            mut command,
            cookies,
            proxy,
            info,
            quick,
            stops_after_first: _,
        } = self;
        // Mode `0700`, the audio of the bot is no one else's: `tempfile` follows the umask.
        let workdir = tempfile::Builder::new()
            .prefix("tsmusic-yt-dlp-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        command.current_dir(workdir.path()).args([
            "--no-playlist",
            "--quiet",
            "--no-progress",
            "--socket-timeout",
            STREAM_SOCKET_TIMEOUT,
            "--downloader-args",
            FFMPEG_INPUT_TIMEOUT,
            "--format",
            format,
            "--output",
            "-",
        ]);
        if info.is_some() {
            command
                .args(["--load-info-json", "-"])
                .stdin(Stdio::piped());
        } else {
            command.arg("--").arg(url).stdin(Stdio::null());
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(json) = info {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            // On a thread, the JSON is larger than the pipe. A failed write ends `yt-dlp`
            // with an error of its own, which is logged and retried like any other.
            let span = Span::current();
            thread::spawn(move || {
                let _span = span.enter();
                if let Err(err) = stdin.write_all(json.as_bytes()) {
                    debug!("the JSON of the lookup did not reach yt-dlp: {err}");
                }
            });
        }
        stop.watch(&child, Signal::TERM);
        let start_timeout = if quick {
            timeouts.quick
        } else {
            timeouts.usual
        };
        let first_byte = watch_start(&child, start_timeout);

        // Both are `Some`, they were set to `piped` above.
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        // Drained on a thread, a full stderr pipe would stop `yt-dlp`.
        // Each line is redacted before the tail is cut, a cut never leaves a part of a secret.
        let stderr =
            thread::spawn(move || read_tail_with(&mut stderr, |line| redact(proxy.as_ref(), line)));

        Ok(Running {
            child,
            stdout,
            stderr: Some(stderr),
            first_byte: Some(first_byte),
            _cookies: cookies,
            _workdir: workdir,
        })
    }
}

/// The error output without the warnings of a run created `with_warnings`: a track gets
/// two or more, they would hide the error in the log.
fn without_warnings(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|line| !line.starts_with("WARNING:"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The error output of `yt-dlp` as it may go to the log, without the proxy's password.
fn redact(proxy: Option<&Proxy>, stderr: &str) -> String {
    match proxy {
        Some(proxy) => proxy.redact(stderr),
        None => stderr.to_owned(),
    }
}

/// What a stream needs from its source, also to start `yt-dlp` again.
pub(super) struct StreamSpec {
    pub(super) url: String,
    /// The `--format` of every attempt.
    pub(super) format: &'static str,
    /// The run of attempt `n`, counting from 1, before the options of a stream are added.
    pub(super) prepare: Box<dyn Fn(u32) -> YtDlp + Send>,
    /// A reason in the error output of attempt `n` that another attempt does not fix, as
    /// the error the stream ends with. Its message may reach the chat, see
    /// `player::chat_reason`.
    pub(super) known: Known,
}

/// See `StreamSpec::known`: the attempt and the error output give the error, if known.
pub(super) type Known = Box<dyn Fn(u32, &str) -> Option<io::Error> + Send>;

impl StreamSpec {
    /// Attempt `attempt` of the stream, counting from 1.
    fn spawn(&self, attempt: u32, timeouts: StartTimeouts, stop: &Stopper) -> io::Result<Running> {
        (self.prepare)(attempt).spawn_stream(&self.url, self.format, timeouts, stop)
    }
}

/// Starts `yt-dlp` writing the audio to its stdout. `std::process`, not tokio: the audio
/// side reads it with a plain `Read` on its own thread. Up to `attempts` runs in total
/// while no audio has come. `stop` ends the processes at once and prevents retries.
pub(super) fn stream(spec: StreamSpec, attempts: u32, stop: Stopper) -> io::Result<AudioInput> {
    // Taken here, not on the thread that reads: a retry starts there.
    let timeouts = start_timeouts();
    let running = spec.spawn(1, timeouts, &stop)?;
    Ok(AudioInput::Stream(Box::new(ChildReader {
        spec,
        timeouts,
        attempt: 1,
        attempts,
        started: false,
        running,
        stop,
    })))
}

/// The audio of a track, starting `yt-dlp` again while nothing has been read yet.
///
/// After the first byte ffmpeg already has the start of the file, a new process
/// would send it from the beginning again, so a later failure stays an error.
struct ChildReader {
    spec: StreamSpec,
    timeouts: StartTimeouts,
    /// Counts from 1.
    attempt: u32,
    /// Attempts allowed in total, 1 means no retry.
    attempts: u32,
    started: bool,
    running: Running,
    /// A stopped playback signalled the process, its end is no failure and is not retried.
    stop: Stopper,
}

impl Read for ChildReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.running.stdout.read(buf)?;
            if buf.is_empty() {
                return Ok(0);
            }
            if n > 0 {
                self.started = true;
                // Dropping it tells the watchdog the stream started.
                self.running.first_byte = None;
                return Ok(n);
            }
            if self.stop.is_stopped() {
                return Ok(0);
            }
            match self
                .running
                .finish(|tail| (self.spec.known)(self.attempt, tail))
            {
                Ok(()) => return Ok(0),
                Err(failure)
                    if failure.can_retry() && !self.started && self.attempt < self.attempts =>
                {
                    self.attempt += 1;
                    warn!(
                        "yt-dlp gave no audio, trying again ({}/{})",
                        self.attempt, self.attempts
                    );
                    // The old process has exited, replacing it reaps it in `Drop`.
                    self.running = self.spec.spawn(self.attempt, self.timeouts, &self.stop)?;
                }
                Err(failure) => return Err(failure.into()),
            }
        }
    }
}

/// Stops `child` when it has sent nothing after `timeout`: SIGTERM, then SIGKILL.
/// Its stdout then ends, and `ChildReader` retries like after any failure before the first
/// byte. Dropping the returned sender ends the watch.
fn watch_start(child: &Child, timeout: Duration) -> sync_mpsc::Sender<()> {
    let (first_byte, started) = sync_mpsc::channel::<()>();
    let attempt = Stopper::new();
    attempt.watch(child, Signal::TERM);
    let span = Span::current();
    thread::spawn(move || {
        let _span = span.enter();
        if let Err(RecvTimeoutError::Timeout) = started.recv_timeout(timeout) {
            warn!(
                "yt-dlp sent no audio in {} s, stopping it",
                timeout.as_secs()
            );
            attempt.stop();
        }
    });
    first_byte
}

/// One running `yt-dlp`. Dropping it stops the process, see `process::stop`.
struct Running {
    child: Child,
    stdout: ChildStdout,
    /// Taken when the process ends, so the tail is logged once.
    stderr: Option<JoinHandle<String>>,
    /// Dropped at the first byte or with the process, which ends its `watch_start`.
    first_byte: Option<sync_mpsc::Sender<()>>,
    /// Fields drop after `drop` has stopped the process, so it never loses its cookies.
    _cookies: Option<CookieCopy>,
    /// Removed after the process has stopped, with what it left behind.
    _workdir: TempDir,
}

impl Running {
    /// A stream that ends because `yt-dlp` failed is an error, not the end of the track.
    fn finish(&mut self, known: impl Fn(&str) -> Option<io::Error>) -> Result<(), Failure> {
        let status = self.child.wait().map_err(Failure::Wait)?;
        if status.success() {
            return Ok(());
        }
        // Taken once, a second call after the failure only sees the exit status.
        let tail = self
            .stderr
            .take()
            .map(|stderr| stderr.join().unwrap_or_default())
            .unwrap_or_default();
        // The player logs the failure with the title, the output is only needed when
        // the reason is not recognised.
        match known(&tail) {
            Some(err) => {
                debug!("yt-dlp failed with {status}: {tail}");
                Err(Failure::Known(err))
            }
            None => {
                warn!("yt-dlp failed with {status}: {tail}");
                Err(Failure::Exit(status))
            }
        }
    }
}

/// Why a `yt-dlp` stream ended with an error.
enum Failure {
    Wait(io::Error),
    /// Another attempt does not help, so it is not retried.
    Known(io::Error),
    Exit(ExitStatus),
}

impl Failure {
    fn can_retry(&self) -> bool {
        matches!(self, Failure::Exit(_))
    }
}

/// The decoder only takes `io::Error`, the message is kept for the log.
impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Wait(err) | Failure::Known(err) => err,
            Failure::Exit(status) => io::Error::other(format!("yt-dlp exited with {status}")),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Stops `yt-dlp` if the track was skipped and reaps it to avoid a zombie process.
        process::stop(&mut self.child);
    }
}

/// Drops a last line that was cut in the middle.
fn keep_whole_lines(output: &mut Vec<u8>) {
    let whole = output
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |end| end + 1);
    output.truncate(whole);
}
