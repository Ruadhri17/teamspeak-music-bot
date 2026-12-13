//! What one client plays, as far as a test needs it: the pitch of a sine tone.

use audiopus::{Channels, SampleRate, coder::Decoder, packet::Packet};

/// The rate of TeamSpeak Opus, samples per second and channel.
const RATE: u32 = 48_000;

const CHANNELS: usize = 2;

/// How much sound one estimate takes, half a second. A song that changes within it gives a
/// pitch between the two, the next window is clean.
const WINDOW: u32 = RATE / 2;

/// The longest Opus frame, 120 ms.
const MAX_FRAME: usize = 5760;

/// A crossing counts only from below minus this to above it, so the noise Opus adds around
/// zero does not count. The test tones are ffmpeg sines at 1/8 of full scale, the bot's
/// upmix to stereo takes 3 dB off and its default volume 21 dB more, so a tone arrives
/// with a peak of about 0.008. This is low enough for a tone at a fourth of that.
const LEVEL: f32 = 0.001;

/// How far a pitch may be off. The tones of the tests are 440, 660 and 880 Hz, and the
/// first window of a tone reads up to 2 % low as Opus starts it softly.
const TONE_MARGIN: f32 = 0.05;

/// Whether a pitch heard is the tone of `hz`.
pub(crate) fn is_tone(heard: f32, hz: f32) -> bool {
    (heard - hz).abs() <= hz * TONE_MARGIN
}

/// Decodes the voice packets of one client and estimates the pitch of a sine tone in them
/// by counting its rises through zero. A new one is needed for every stretch of sound, as
/// the client starts a fresh encoder for it.
pub(crate) struct Ear {
    decoder: Decoder,
    pcm: Vec<f32>,
    /// Whether the left channel was last below minus `LEVEL`, so the next sample above
    /// `LEVEL` is a rise.
    below: bool,
    rises: u32,
    samples: u32,
}

impl Ear {
    pub(crate) fn new() -> Self {
        Self {
            decoder: Decoder::new(SampleRate::Hz48000, Channels::Stereo)
                .expect("Opus decodes 48 kHz stereo"),
            pcm: vec![0.0; MAX_FRAME * CHANNELS],
            below: false,
            rises: 0,
            samples: 0,
        }
    }

    /// Takes one Opus packet, returns the pitch in Hz each time a window is full.
    pub(crate) fn hear(&mut self, opus: &[u8]) -> Result<Option<f32>, audiopus::Error> {
        let packet = Packet::try_from(opus)?;
        let signals = (&mut self.pcm).try_into()?;
        let decoded = self.decoder.decode_float(Some(packet), signals, false)?;
        let mut pitch = None;
        // The left channel is enough.
        for &sample in self.pcm[..decoded * CHANNELS].iter().step_by(CHANNELS) {
            if sample > LEVEL && self.below {
                self.rises += 1;
                self.below = false;
            } else if sample < -LEVEL {
                self.below = true;
            }
            self.samples += 1;
            if self.samples == WINDOW {
                pitch = Some(self.rises as f32 * RATE as f32 / WINDOW as f32);
                self.rises = 0;
                self.samples = 0;
            }
        }
        Ok(pitch)
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use audiopus::{Application, Bitrate, Channels, SampleRate, coder::Encoder};

    use super::{CHANNELS, Ear, RATE, is_tone};

    const FRAME: u32 = RATE / 50;

    fn pitches_of_a_sine(hz: f32, peak: f32) -> Vec<f32> {
        let mut encoder =
            Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio).unwrap();
        encoder.set_bitrate(Bitrate::BitsPerSecond(96_000)).unwrap();
        let mut ear = Ear::new();
        let mut pitches = Vec::new();
        let mut packet = vec![0; 4000];
        for frame in 0..100 {
            let pcm: Vec<f32> = (0..FRAME)
                .flat_map(|i| {
                    let t = (frame * FRAME + i) as f32 / RATE as f32;
                    [peak * (TAU * hz * t).sin(); CHANNELS]
                })
                .collect();
            let len = encoder.encode_float(&pcm, &mut packet).unwrap();
            pitches.extend(ear.hear(&packet[..len]).unwrap());
        }
        pitches
    }

    #[test]
    fn hears_the_pitch_of_a_sine_as_loud_as_the_bot_plays_it() {
        for hz in [440.0, 660.0, 880.0] {
            for peak in [0.008, 0.002] {
                let pitches = pitches_of_a_sine(hz, peak);
                assert!(
                    pitches.iter().all(|&pitch| is_tone(pitch, hz)),
                    "{hz} Hz at {peak} heard as {pitches:?}"
                );
            }
        }
    }

    #[test]
    fn hears_no_pitch_in_silence() {
        assert_eq!(pitches_of_a_sine(440.0, 0.0), [0.0; 4]);
    }
}
