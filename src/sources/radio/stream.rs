//! The stream of a station on its way to ffmpeg, let go while nobody hears it. An HLS
//! station comes through `hls`, the rest of the way is the same.

use std::{io, time::Duration};

use tokio::{
    runtime::Handle,
    sync::mpsc::{self, error::TrySendError},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, debug, warn};

use super::{
    Bitrate, RadioError, chain, hls,
    link::{Kind, kind},
    metadata::{NowPlaying, Splitter, metaint},
    net::{client, get},
    station::{Delivery, Station, StreamUrl},
};
use crate::{audio::AudioInput, process::Stopper};

/// Chunks of a stream between the download and ffmpeg, a few seconds of audio. Room
/// for the burst a station sends when a listener connects.
const CHUNKS: usize = 64;
/// The bytes a station may send at once on connecting. After this burst a station sends
/// in real time. A link that sends faster is a file, and reading it at full speed would
/// only take the network and the CPU of the audio.
const MAX_BURST: usize = 2 * 1024 * 1024;
/// The bytes a second a station may send after the burst, 4 Mbit/s, far above any radio.
const MAX_RATE: usize = 512 * 1024;

/// How long a stream may go unheard before the bot lets it go: ffmpeg reads nothing while
/// the bot is paused. Counted from the last chunk that got into the channel, once the
/// buffers of the bot are full. A station sends all the time, about 60 MB an hour at
/// 128 kbit/s.
pub(super) const UNHEARD: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(30)
};

/// Starts the stream of a station. It is fetched on a task of the runtime, and its audio
/// reaches ffmpeg through a channel. `now` gets what the station says it plays. `bitrate`
/// chooses the variant of an HLS station.
pub fn open(
    station: &Station,
    bitrate: Bitrate,
    stop: &Stopper,
) -> Result<(AudioInput, NowPlaying), RadioError> {
    let runtime = Handle::try_current().map_err(|_| RadioError::Setup)?;
    let (sender, receiver) = mpsc::channel(CHUNKS);
    let now = NowPlaying::default();
    runtime.spawn(
        download(
            station.stream.clone(),
            station.delivery,
            bitrate,
            sender,
            now.clone(),
            stop.token(),
        )
        .in_current_span(),
    );
    let reader = Chunks {
        receiver,
        chunk: Vec::new(),
        read: 0,
    };
    Ok((AudioInput::Stream(Box::new(reader)), now))
}

/// Sends the audio of `stream` until the playback stops or ffmpeg is gone. Any other end
/// is an error that goes to ffmpeg's input, the playback fails with it.
async fn download(
    stream: StreamUrl,
    delivery: Delivery,
    bitrate: Bitrate,
    sender: mpsc::Sender<io::Result<Vec<u8>>>,
    now: NowPlaying,
    stop: CancellationToken,
) {
    let result = tokio::select! {
        () = stop.cancelled() => return,
        () = sender.closed() => return,
        result = send_stream(&stream, delivery, bitrate, &sender, &now) => result,
    };
    if let Err(err) = result {
        warn!("the radio at {} failed: {}", stream.host(), chain(&err));
        let _ = sender.send(Err(io::Error::other(err))).await;
    }
}

/// `Ok` when ffmpeg is gone. A stream not heard for `UNHEARD` is let go, it costs the
/// network and the station drops a listener that falls behind anyway. It is fetched again
/// once ffmpeg read what the channel held, while the rest of the audio the bot kept ready
/// plays, so it goes on live. HLS goes on where it stopped while the station still lists
/// that file.
async fn send_stream(
    stream: &StreamUrl,
    delivery: Delivery,
    bitrate: Bitrate,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    now: &NowPlaying,
) -> Result<(), RadioError> {
    let mut position = hls::Position::default();
    loop {
        let listened = match delivery {
            Delivery::Stream => listen(stream, sender, now).await?,
            Delivery::Hls => hls::listen(stream, bitrate, sender, &mut position).await?,
        };
        match listened {
            Listened::Closed => return Ok(()),
            Listened::Unheard { dropped } => {
                debug!(
                    "let the radio at {} go while it is not heard, {dropped} chunks dropped",
                    stream.host()
                );
                // ffmpeg read all the channel holds: room for the burst a station sends
                // on connecting. With less, most of it would be dropped, a gap after the
                // first chunk.
                if sender.reserve_many(CHUNKS).await.is_err() {
                    return Ok(());
                }
                debug!("the radio at {} is heard again", stream.host());
            }
        }
    }
}

/// Why `listen` or `hls::listen` let a stream go.
pub(super) enum Listened {
    /// ffmpeg is gone.
    Closed,
    /// Nothing reached ffmpeg for `UNHEARD`, `dropped` chunks meanwhile.
    Unheard { dropped: usize },
}

/// One connection to a stream. A station never ends its stream on its own, so its end is
/// `Ended`.
async fn listen(
    stream: &StreamUrl,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    now: &NowPlaying,
) -> Result<Listened, RadioError> {
    let mut answer = get(client()?, &stream.0, true).await?;
    if kind(answer.url(), answer.headers())? != Kind::Stream {
        return Err(RadioError::NotStream);
    }
    let mut splitter = Splitter::new(metaint(answer.headers())?);
    let started = Instant::now();
    let mut received: u128 = 0;
    let mut dropped = 0;
    let mut heard = started;
    while let Some(chunk) = answer.chunk().await? {
        received += chunk.len() as u128;
        let allowed = MAX_BURST as u128 + started.elapsed().as_millis() * MAX_RATE as u128 / 1000;
        if received > allowed {
            return Err(RadioError::File);
        }
        let mut audio = Vec::with_capacity(chunk.len());
        splitter.feed(&chunk, &mut audio, now);
        if audio.is_empty() {
            continue;
        }
        match sender.try_send(Ok(audio)) {
            Ok(()) => {
                if dropped > 0 {
                    debug!(
                        "dropped {dropped} chunks of the radio at {} while it was not heard",
                        stream.host()
                    );
                    dropped = 0;
                }
                heard = Instant::now();
            }
            // Paused: ffmpeg reads nothing while the frame buffer is full. What the station
            // sends meanwhile is missed, so the stream goes on live after a resume.
            Err(TrySendError::Full(_)) => {
                dropped += 1;
                if heard.elapsed() >= UNHEARD {
                    return Ok(Listened::Unheard { dropped });
                }
            }
            Err(TrySendError::Closed(_)) => return Ok(Listened::Closed),
        }
    }
    Err(RadioError::Ended)
}

/// ffmpeg's input: the chunks of `download`, an error as a read error, the end when the
/// download is over.
struct Chunks {
    receiver: mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    /// How much of `chunk` was read.
    read: usize,
}

impl io::Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.read == self.chunk.len() {
            // On the thread that feeds ffmpeg, never on the runtime.
            match self.receiver.blocking_recv() {
                Some(chunk) => {
                    self.chunk = chunk?;
                    self.read = 0;
                }
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.read);
        buf[..n].copy_from_slice(&self.chunk[self.read..self.read + n]);
        self.read += n;
        Ok(n)
    }
}
