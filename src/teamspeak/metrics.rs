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
    /// How long each frame sent since the last report took to encode. Emptied by
    /// `report` but kept with its memory: it grows in the 20 ms tick, only once.
    encode: Vec<Duration>,
    counts: Counts,
}

/// What `report` sums up besides the encoding times, started over each interval.
#[derive(Debug, Default)]
struct Counts {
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
            self.counts.late += 1;
        }
        self.counts.max_late = self.counts.max_late.max(late);
    }

    /// A frame went out, `encode` is how long its volume and Opus took.
    pub fn sent(&mut self, encode: Duration) {
        self.encode.push(encode);
    }

    /// The buffer was empty while a stream that has not ended was playing.
    pub fn underrun(&mut self) {
        self.counts.underruns += 1;
    }

    /// The clock was so late that it started over.
    pub fn resync(&mut self) {
        self.counts.resyncs += 1;
    }

    /// The summary since the last report, which starts counting again.
    /// `None` when no frame went out and nothing went wrong, and for a healthy interval
    /// unless `healthy` asks for it: it would only be logged at `debug`.
    pub fn report(&mut self, healthy: bool) -> Option<Report> {
        let counts = std::mem::take(&mut self.counts);
        let report = summary(&mut self.encode, &counts, healthy);
        self.encode.clear();
        report
    }
}

/// The percentiles come from `select_nth_unstable`, linear in the number of frames, where
/// a sort was not: an hour long interval holds 180 000 of them.
fn summary(encode: &mut [Duration], counts: &Counts, healthy: bool) -> Option<Report> {
    if encode.is_empty() && counts.underruns == 0 && counts.resyncs == 0 {
        return None;
    }
    let trouble = counts.underruns > 0 || counts.resyncs > 0;
    if !trouble && !healthy {
        return None;
    }
    let frames = encode.len();
    let (median, p99, max) = if frames == 0 {
        Default::default()
    } else {
        // The share `p` of the frames took at most this long, `at(100)` is the slowest.
        let mut at = |p: usize| {
            *encode
                .select_nth_unstable((frames * p / 100).min(frames - 1))
                .1
        };
        (at(50), at(99), at(100))
    };
    let line = format!(
        "audio: {frames} frames, encoding median {}, p99 {}, max {}, {} underruns, {} late \
         ticks (max {}), {} clock restarts",
        millis(median),
        millis(p99),
        millis(max),
        counts.underruns,
        counts.late,
        millis(counts.max_late),
        counts.resyncs,
    );
    Some(Report { line, trouble })
}

fn millis(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1000.0)
}
