//! The edited sound: read by position, cut to the sample, sped up without changing pitch.
//! Everything counts samples from the start of the video, so cuts can't add up to drift.

use crate::error::While;
use crate::probe::{AudioInfo, Info, LOWEST_RATE, keep_only, open, stream};
use crate::tempo::Tempo;
use crate::video::{AGAIN, next_packet, to_first_byte};
use crate::{MICROS, MediaError};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::context::Input;
use ffmpeg_next::format::{Sample, sample};
use ffmpeg_next::software::resampling;
use ffmpeg_next::{ChannelLayout, Rational, Rescale, codec, decoder, frame};
use saycut_core::{Micros, Output, Timeline};

/// Samples handled at once.
const BLOCK: usize = 4096;
/// AAC and MP3 need the packets before a point to decode it correctly.
const RUN_UP: Micros = 150_000;
/// Timestamps closer than this to where the sound already is are rounding, not gaps.
const JITTER_PER_SECOND: i64 = 100;
/// Longer gaps aren't kept in memory as silence. A damaged file can claim one of any length.
const LONGEST_HELD_GAP_SECONDS: i64 = 5;
const PACKED: Sample = Sample::F32(sample::Type::Packed);

/// Reads decoded sound from any position, as interleaved samples.
struct AudioReader {
    input: Input,
    decoder: decoder::Audio,
    resampler: Option<resampling::Context>,
    stream: usize,
    start: Micros,
    base: Rational,
    rate: u32,
    channels: usize,
    /// Decoded samples, the first of them at position `at`.
    held: Vec<f32>,
    at: i64,
    /// There is no sound from here until `at`.
    quiet: i64,
    /// Nothing decoded since the last seek.
    fresh: bool,
    ended: bool,
}

impl AudioReader {
    fn open(
        info: &Info,
        audio: &AudioInfo,
        rate: u32,
        channels: usize,
    ) -> Result<Self, MediaError> {
        let mut input = open(&info.path)?;
        keep_only(&mut input, audio.stream);
        let (base, parameters) = {
            let stream = stream(&input, audio.stream)?;
            (stream.time_base(), stream.parameters())
        };
        let mut decoder = codec::Context::from_parameters(parameters)
            .while_("opening the sound")?
            .decoder();
        decoder.set_packet_time_base(base);
        Ok(Self {
            input,
            decoder: decoder.audio().while_("opening the sound")?,
            resampler: None,
            stream: audio.stream,
            start: info.start,
            base,
            rate,
            channels,
            held: Vec::new(),
            at: i64::MAX,
            quiet: i64::MAX,
            fresh: true,
            ended: false,
        })
    }

    fn end(&self) -> i64 {
        self.at
            .saturating_add((self.held.len() / self.channels) as i64)
    }

    /// Appends `count` samples per channel from position `from`. Where there is no sound, it is silent.
    fn read(&mut self, from: i64, count: usize, out: &mut Vec<f32>) -> Result<(), MediaError> {
        let to = from + count as i64;
        if from < self.quiet || from > self.end().saturating_add(2 * i64::from(self.rate)) {
            self.seek(from)?;
        }
        while !self.ended && (self.fresh || self.end() < to) {
            self.decode()?;
            let old = (from - self.at).clamp(0, self.end() - self.at);
            self.held.drain(..old as usize * self.channels);
            self.at += old;
            if old > 0 {
                self.quiet = self.at;
            }
        }
        let silence =
            |samples: i64| std::iter::repeat_n(0.0, samples.max(0) as usize * self.channels);
        let (first, last) = (from.max(self.at).min(to), to.min(self.end()));
        if self.fresh || last <= first {
            out.extend(silence(to - from));
            return Ok(());
        }
        out.extend(silence(first - from));
        let index = |position: i64| (position - self.at) as usize * self.channels;
        out.extend(&self.held[index(first)..index(last)]);
        out.extend(silence(to - last));
        Ok(())
    }

    fn seek(&mut self, from: i64) -> Result<(), MediaError> {
        seek_sound(
            &mut self.input,
            self.start + from.rescale(Rational(1, self.rate as i32), MICROS),
        )?;
        self.decoder.flush();
        self.resampler = None;
        self.held.clear();
        (self.at, self.quiet, self.fresh, self.ended) = (from, from, true, false);
        Ok(())
    }

    /// Decodes until there are more samples or the sound ends.
    fn decode(&mut self) -> Result<(), MediaError> {
        let mut decoded = frame::Audio::empty();
        loop {
            match self.decoder.receive_frame(&mut decoded) {
                Ok(()) => return self.take(&mut decoded),
                Err(ffmpeg::Error::Eof) => {
                    self.ended = true;
                    if let Some(mut resampler) = self.resampler.take() {
                        let mut rest = self.room(resampler.delay().map_or(0, |d| d.output));
                        if resampler.flush(&mut rest).is_ok() {
                            append(&rest, self.channels, &mut self.held);
                        }
                    }
                    return Ok(());
                }
                Err(AGAIN) => match next_packet(&mut self.input, self.stream) {
                    Ok(Some(packet)) => match self.decoder.send_packet(&packet) {
                        // One bad packet costs a few milliseconds, not the video.
                        Ok(()) | Err(ffmpeg::Error::InvalidData) => {}
                        Err(error) => return Err(error).while_("decoding the sound"),
                    },
                    Ok(None) => self.decoder.send_eof().while_("decoding the sound")?,
                    Err(_) => return Err(self.damaged()),
                },
                Err(ffmpeg::Error::InvalidData) => {}
                Err(_) => return Err(self.damaged()),
            }
        }
    }

    fn take(&mut self, decoded: &mut frame::Audio) -> Result<(), MediaError> {
        if decoded.rate() < LOWEST_RATE {
            return Err(self.damaged());
        }
        // Some files don't say which speaker is which.
        if decoded.channel_layout().bits() == 0 {
            decoded.set_channel_layout(ChannelLayout::default(i32::from(decoded.channels())));
        }
        if let Some(time) = decoded.timestamp() {
            let time = time.rescale(self.base, MICROS) - self.start;
            let position = time.rescale(MICROS, Rational(1, self.rate as i32));
            if self.fresh {
                self.at = position
            } else {
                self.bridge(position)
            }
        }
        self.fresh = false;
        let same = |r: &resampling::Context| {
            let from = r.input();
            (from.format, from.rate, from.channel_layout)
                == (decoded.format(), decoded.rate(), decoded.channel_layout())
        };
        if !self.resampler.as_ref().is_some_and(same) {
            let to = ChannelLayout::default(self.channels as i32);
            let (format, layout, rate) =
                (decoded.format(), decoded.channel_layout(), decoded.rate());
            let resampler = resampling::Context::get(format, layout, rate, PACKED, to, self.rate);
            self.resampler = Some(resampler.while_("converting the sound")?);
        }
        let coming = (decoded.samples() as i64).rescale(
            Rational(1, decoded.rate() as i32),
            Rational(1, self.rate as i32),
        );
        let mut converted = self.room(coming + self.inside());
        if let Some(resampler) = &mut self.resampler {
            resampler
                .run(decoded, &mut converted)
                .while_("converting the sound")?;
        }
        append(&converted, self.channels, &mut self.held);
        Ok(())
    }

    /// Samples the resampler has taken in and not given back yet.
    fn inside(&self) -> i64 {
        self.resampler
            .as_ref()
            .and_then(|r| r.delay())
            .map_or(0, |d| d.output)
    }

    /// Fills a hole in the recording with silence, so what follows stays in step.
    fn bridge(&mut self, position: i64) {
        let hole = position - self.end() - self.inside();
        if hole > i64::from(self.rate) * LONGEST_HELD_GAP_SECONDS {
            // At most one block from just before the gap is lost.
            self.quiet = self.end();
            self.held.clear();
            self.at = position;
        } else if hole > i64::from(self.rate) / JITTER_PER_SECOND {
            self.held
                .resize(self.held.len() + hole as usize * self.channels, 0.0);
        }
    }

    /// A frame with space for `samples` and a little more, since the resampler rounds.
    fn room(&self, samples: i64) -> frame::Audio {
        frame::Audio::new(
            PACKED,
            samples as usize + 32,
            ChannelLayout::default(self.channels as i32),
        )
    }

    fn damaged(&self) -> MediaError {
        let at = if self.fresh { 0 } else { self.at.max(0) };
        MediaError::Damaged(at.rescale(Rational(1, self.rate as i32), MICROS))
    }
}

/// Moves to a little before `time`, or to the first packet when there is nothing that early.
pub(crate) fn seek_sound(input: &mut Input, time: Micros) -> Result<(), MediaError> {
    let at = time - RUN_UP;
    // SAFETY: the input is open, and this is a plain number.
    let first = unsafe { (*input.as_ptr()).start_time };
    if at <= first && to_first_byte(input) {
        return Ok(());
    }
    input
        .seek(at, ..at)
        .or_else(|_| input.seek(at, ..))
        .while_("moving to another part of the sound")
}

/// Adds a frame of interleaved samples to `to`.
fn append(frame: &frame::Audio, channels: usize, to: &mut Vec<f32>) {
    let bytes = frame.samples() * channels * size_of::<f32>();
    if bytes > 0 {
        to.extend(
            frame.data(0)[..bytes]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_ne_bytes(*b)),
        );
    }
}

/// A stretch of kept sound, in samples.
struct Piece {
    source: i64,
    /// Where it starts once the cuts are made.
    first: i64,
    length: i64,
}

/// The edited sound, a block at a time.
pub struct EditedAudio {
    reader: AudioReader,
    pieces: Vec<Piece>,
    reversed: bool,
    kept: i64,
    taken: i64,
    tempo: Option<Tempo>,
    output: Output,
    made: i64,
    total: i64,
}

impl EditedAudio {
    /// For playing: starts at `from`, a moment of the edited video, at the rate the speakers want.
    /// `None` when there is nothing to hear.
    pub fn play(
        info: &Info,
        timeline: &Timeline,
        output: Output,
        from: Micros,
        rate: u32,
    ) -> Result<Option<Self>, MediaError> {
        let Some(audio) = info.audio.as_ref().filter(|_| output.audio) else {
            return Ok(None);
        };
        let mut sound = Self::at_rate(info, audio, timeline, output, rate)?;
        let samples = |time: f64| (time * f64::from(rate) / 1_000_000.0) as i64;
        sound.made = samples(from as f64).clamp(0, sound.total);
        sound.taken = samples(from as f64 * timeline.factor).clamp(0, sound.kept);
        Ok(Some(sound))
    }

    pub(crate) fn open(
        info: &Info,
        audio: &AudioInfo,
        timeline: &Timeline,
        output: Output,
    ) -> Result<Self, MediaError> {
        // Rates every player handles. Anything unusual becomes 48 kHz.
        let rate = if matches!(audio.sample_rate, 32000 | 44100 | 48000) {
            audio.sample_rate
        } else {
            48000
        };
        Self::at_rate(info, audio, timeline, output, rate)
    }

    fn at_rate(
        info: &Info,
        audio: &AudioInfo,
        timeline: &Timeline,
        output: Output,
        rate: u32,
    ) -> Result<Self, MediaError> {
        let channels = audio.channels.min(2) as usize;
        let samples = |time: Micros| time.rescale(MICROS, Rational(1, rate as i32));
        let mut pieces = Vec::new();
        let mut before = 0;
        for span in &timeline.segments {
            // Both ends are rounded from the running total, so rounding never piles up.
            let (first, end) = (samples(before), samples(before + span.len()));
            pieces.push(Piece {
                source: samples(span.from),
                first,
                length: end - first,
            });
            before += span.len();
        }
        let tempo = (timeline.factor != 1.0).then(|| Tempo::new(timeline.factor, rate, channels));
        Ok(Self {
            reader: AudioReader::open(info, audio, rate, channels)?,
            pieces,
            reversed: timeline.reversed,
            kept: samples(before),
            taken: 0,
            tempo,
            output,
            made: 0,
            total: samples(output.duration),
        })
    }

    pub fn channels(&self) -> usize {
        self.reader.channels
    }

    pub fn rate(&self) -> u32 {
        self.reader.rate
    }

    /// The next stretch, or `None` at the end. The lengths add up to exactly the video's.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<Vec<f32>>, MediaError> {
        let channels = self.channels();
        let left = (self.total - self.made) as usize * channels;
        if left == 0 {
            return Ok(None);
        }
        let mut block = Vec::new();
        while block.is_empty() {
            let kept = self.cut()?;
            let done = kept.is_empty();
            block = match &mut self.tempo {
                Some(tempo) => tempo.change(kept, done),
                None => kept,
            };
            if block.is_empty() && done {
                // A changed tempo can come out a few samples short.
                block.resize(left.min(BLOCK * channels), 0.0);
            }
        }
        block.resize(block.len().min(left), 0.0);
        let rate = f64::from(self.rate());
        for (i, samples) in block.chunks_exact_mut(channels).enumerate() {
            let at = ((self.made + i as i64) as f64 / rate * 1_000_000.0) as Micros;
            let gain = (self.output.volume * self.output.fade(at)) as f32;
            samples
                .iter_mut()
                .for_each(|s| *s = (*s * gain).clamp(-1.0, 1.0));
        }
        self.made += (block.len() / channels) as i64;
        Ok(Some(block))
    }

    /// The next samples with the cuts made, at normal speed. Empty at the end.
    fn cut(&mut self) -> Result<Vec<f32>, MediaError> {
        let count = (self.kept - self.taken).min(BLOCK as i64);
        // Backwards takes blocks from the end and flips each one.
        let from = if self.reversed {
            self.kept - self.taken - count
        } else {
            self.taken
        };
        self.taken += count;
        let mut block = Vec::with_capacity(count as usize * self.channels());
        for piece in &self.pieces {
            let (a, b) = (
                from.max(piece.first),
                (from + count).min(piece.first + piece.length),
            );
            if a < b {
                self.reader
                    .read(piece.source + a - piece.first, (b - a) as usize, &mut block)?;
            }
        }
        if self.reversed {
            return Ok(block
                .chunks_exact(self.channels())
                .rev()
                .flatten()
                .copied()
                .collect());
        }
        Ok(block)
    }
}
