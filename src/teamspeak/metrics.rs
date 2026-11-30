//! Audio statistics of the client, summed up every `logging.metrics_interval`: the frames
//! that went out and how long encoding one took, how late the 20 ms clock was, and how
//! often the buffer ran dry in the middle of a stream. Nothing is reported while the bot
//! is silent. A healthy interval is logged at `debug`, one with a gap the listeners may
//! hear at `warn`: the buffer ran dry or the clock started over. Late ticks alone are
//! not a gap, the missed frames go out at once and the listeners' buffers take them.

use std::time::Duration;

/// A tick later than this counts as late, a quarter of a frame.
pub const LATE: Duration = Duration::from_millis(5);

#[derive(Debug, Default)]
pub struct AudioMetrics {
    /// How long each frame sent since the last report took to encode.
    encode: Vec<Duration>,
    late: u64,
    max_late: Duration,
    underruns: u64,
    resyncs: u64,
}

/// The summary of one interval.
#[derive(Debug, PartialEq)]
pub struct Report {
    pub line: String,
    /// The buffer ran dry or the clock started over.
    pub trouble: bool,
}

impl AudioMetrics {
    pub fn tick(&mut self, late: Duration) {
        if late > LATE {
            self.late += 1;
        }
        self.max_late = self.max_late.max(late);
    }

    /// A frame went out, `encode` is how long its volume and Opus took.
    pub fn sent(&mut self, encode: Duration) {
        self.encode.push(encode);
    }

    /// The buffer was empty while a stream that has not ended was playing.
    pub fn underrun(&mut self) {
        self.underruns += 1;
    }

    /// The clock was so late that it started over.
    pub fn resync(&mut self) {
        self.resyncs += 1;
    }

    /// The summary since the last report, which starts counting again.
    /// `None` when no frame went out and nothing went wrong, and for a healthy interval
    /// unless `healthy` asks for it: it would only be logged at `debug`, and sorting the
    /// encoding times of a long interval takes a few milliseconds of the audio loop.
    pub fn report(&mut self, healthy: bool) -> Option<Report> {
        let metrics = std::mem::take(self);
        if metrics.encode.is_empty() && metrics.underruns == 0 && metrics.resyncs == 0 {
            return None;
        }
        let trouble = metrics.underruns > 0 || metrics.resyncs > 0;
        if !trouble && !healthy {
            return None;
        }
        let mut encode = metrics.encode;
        encode.sort_unstable();
        let percentile = |p: usize| {
            encode
                .get((encode.len() * p / 100).min(encode.len().saturating_sub(1)))
                .copied()
                .unwrap_or_default()
        };
        let line = format!(
            "audio: {} frames, encoding median {}, p99 {}, max {}, {} underruns, {} late ticks \
             (max {}), {} clock restarts",
            encode.len(),
            millis(percentile(50)),
            millis(percentile(99)),
            millis(encode.last().copied().unwrap_or_default()),
            metrics.underruns,
            metrics.late,
            millis(metrics.max_late),
            metrics.resyncs,
        );
        Some(Report { line, trouble })
    }
}

fn millis(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1000.0)
}
