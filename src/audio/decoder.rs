//! Decoder: ffmpeg as a child process.
//!
//! Input always via stdin (`-i pipe:0`), never a URL in the arguments.
//! Output: `-f f32le -ac 2 -ar 48000 pipe:1`. A stopped playback kills the process from
//! outside (`process::Stopper`), `Drop` kills it too and reaps it.

use std::{
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    thread::JoinHandle,
};

use super::{AudioError, AudioInput, FRAME_SAMPLES};
use crate::process;

/// One frame as raw `f32le` bytes from ffmpeg.
const FRAME_BYTES: usize = FRAME_SAMPLES * size_of::<f32>();
/// How much of the ffmpeg error output is kept for the log.
const STDERR_TAIL: usize = 2048;

pub struct Decoder {
    child: Child,
    stdout: ChildStdout,
    /// Copies a stream input to ffmpeg, the result tells a read error from the end of the input.
    /// `None` for a file, ffmpeg reads it itself.
    writer: Option<JoinHandle<io::Result<()>>>,
    /// Last `STDERR_TAIL` bytes of the ffmpeg error output.
    stderr: Option<JoinHandle<String>>,
    /// Frames read so far, none at all means the input was not audio.
    frames: u64,
}

impl Decoder {
    pub fn spawn(ffmpeg_path: &Path, input: AudioInput) -> std::io::Result<Self> {
        let mut command = Command::new(ffmpeg_path);
        // Decodes ahead into the frame buffer, the audio clock goes first.
        process::lower_priority(&mut command);
        // Defense in depth: only stdin may be read. ffmpeg already refuses the obvious tricks
        // (absolute paths in `concat`, `file://` in playlists), this also covers what it might not.
        command.args([
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "fd,pipe",
        ]);
        let stream = match input {
            AudioInput::File(file) => {
                // `fd:` on a regular file can seek, `pipe:` never does.
                command.args(["-fd", "0", "-i", "fd:"]).stdin(file);
                None
            }
            AudioInput::Stream(stream) => {
                command.args(["-i", "pipe:0"]).stdin(Stdio::piped());
                Some(stream)
            }
        };
        // `-vn`: a source with video (YouTube's fallback format) has it skipped, not decoded.
        let mut child = command
            .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", "48000", "pipe:1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let writer = stream.map(|mut stream| {
            // `stdin` is piped exactly when there is a stream, so `take` returns `Some`.
            let mut stdin = child.stdin.take().expect("stdin is piped for a stream");
            // Written on a separate thread, otherwise the stdin and stdout pipes can deadlock.
            std::thread::spawn(move || {
                match io::copy(&mut stream, &mut stdin) {
                    // Normal when ffmpeg exits early: killed (`!song next`) or failed on bad input.
                    Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                    result => result.map(drop),
                }
                // `stdin` is dropped here, ffmpeg sees end of input.
            })
        });

        // Read on its own thread, a full stderr pipe would block ffmpeg.
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let stderr = std::thread::spawn(move || read_tail(&mut stderr));

        let stdout = child.stdout.take().expect("stdout is piped");

        Ok(Self {
            child,
            stdout,
            writer,
            stderr: Some(stderr),
            frames: 0,
        })
    }

    /// Stops ffmpeg and waits until the thread that feeds it has let go of the input.
    /// Dropping the decoder does not wait for that, so a program that exits right after
    /// would leave the input behind (a `yt-dlp` process, its copy of the cookies).
    /// Stop the input first (`Stopper`), otherwise this waits for its next read.
    pub fn close(mut self) {
        let writer = self.writer.take();
        // `Drop` kills and reaps ffmpeg, then the writer can end.
        drop(self);
        if let Some(writer) = writer {
            let _ = writer.join();
        }
    }

    /// The ffmpeg process, for `Stopper::watch`.
    pub fn process(&self) -> &Child {
        &self.child
    }

    /// Next 20 ms of audio, `None` at the end of the output.
    /// A last incomplete frame (under 20 ms) is dropped.
    pub fn read_frame(&mut self) -> io::Result<Option<[f32; FRAME_SAMPLES]>> {
        let mut bytes = [0u8; FRAME_BYTES];
        match self.stdout.read_exact(&mut bytes) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }

        let mut frame = [0f32; FRAME_SAMPLES];
        // FRAME_BYTES is a multiple of 4, nothing is left over.
        let (chunks, _) = bytes.as_chunks::<4>();
        for (sample, chunk) in frame.iter_mut().zip(chunks) {
            *sample = f32::from_le_bytes(*chunk);
        }
        self.frames += 1;
        Ok(Some(frame))
    }

    /// Call after `read_frame` returned `None`. Tells the end of the track from a failure:
    /// an input read error, a non-zero ffmpeg exit, or no audio at all. The last one is needed
    /// because ffmpeg exits with 0 on some demuxing errors (e.g. M4A with the index last
    /// in a pipe). A track that breaks off midway with exit 0 still counts as finished.
    pub fn finish(&mut self) -> Result<(), AudioError> {
        let status = self.child.wait().map_err(AudioError::Output)?;
        if let Some(writer) = self.writer.take() {
            writer
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("input thread panicked")))
                .map_err(AudioError::Input)?;
        }
        if !status.success() || self.frames == 0 {
            let stderr = self
                .stderr
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            return Err(AudioError::Ffmpeg { status, stderr });
        }
        Ok(())
    }
}

/// Reads `reader` to the end, keeping the last `STDERR_TAIL` bytes.
pub(crate) fn read_tail(reader: &mut impl Read) -> String {
    read_tail_with(reader, str::to_owned)
}

/// The longest line `read_tail_with` takes, a longer one is left out. Without a limit a
/// process writing without a line break (a progress bar on `\r`) would fill the memory.
const MAX_LINE: usize = 4096;

/// What stands for a line longer than `MAX_LINE`. Not a part of it: a cut could split a
/// secret that `line` would have hidden.
const LINE_LEFT_OUT: &str = "[a line too long for the log was left out]\n";

/// `read_tail`, with each whole line passed through `line` before it is kept, e.g. to
/// redact it before a cut could split what it hides.
pub(crate) fn read_tail_with(
    reader: &mut impl Read,
    mut line: impl FnMut(&str) -> String,
) -> String {
    let mut reader = BufReader::new(reader);
    let mut tail = String::new();
    let mut buf = Vec::new();
    while let Some(complete) = read_line(&mut reader, &mut buf) {
        if complete {
            tail += &line(&String::from_utf8_lossy(&buf));
        } else {
            // The rest of the long line is read and dropped.
            while read_line(&mut reader, &mut buf) == Some(false) {}
            tail += LINE_LEFT_OUT;
        }
        if tail.len() > STDERR_TAIL {
            tail.drain(..tail.ceil_char_boundary(tail.len() - STDERR_TAIL));
        }
    }
    tail.trim().to_string()
}

/// Reads up to `MAX_LINE` bytes of the next line into `buf`. `Some(true)` for a whole
/// line (also the last one without a line break), `Some(false)` for a part of a longer
/// one, `None` at the end.
fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Option<bool> {
    buf.clear();
    match reader.take(MAX_LINE as u64).read_until(b'\n', buf) {
        Ok(0) | Err(_) => None,
        Ok(n) => Some(buf.ends_with(b"\n") || n < MAX_LINE),
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // Kills ffmpeg if it is still running and reaps it to avoid a zombie process.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
