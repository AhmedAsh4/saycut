//! Sound on its way into a file, either as it was or encoded again.

use crate::audio::{EditedAudio, seek_sound};
use crate::error::While;
use crate::probe::{AudioInfo, Info, keep_only, open, stream};
use crate::video::{AGAIN, next_packet};
use crate::{MICROS, MediaError};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::context::Input;
use ffmpeg_next::format::{Sample, sample};
use ffmpeg_next::{ChannelLayout, Packet, Rational, Rescale, codec, encoder, frame};
use saycut_core::{Micros, Output, Timeline};
use std::sync::mpsc::SyncSender;

const PLANAR: Sample = Sample::F32(sample::Type::Planar);
const STEP: &str = "encoding the sound";

pub(crate) type PacketSender = SyncSender<Result<Packet, MediaError>>;

pub(crate) enum Sound {
    Copied {
        input: Input,
        stream: usize,
        base: Rational,
        from: i64,
        length: i64,
    },
    Encoded {
        audio: Box<EditedAudio>,
        encoder: encoder::audio::Encoder,
        base: Rational,
    },
}

impl Sound {
    /// One stretch of the original packets. The few milliseconds before a cut stay in the file, marked as not
    /// to be played, because the decoder needs them.
    pub fn copy(
        info: &Info,
        audio: &AudioInfo,
        from: Micros,
        length: Micros,
    ) -> Result<Self, MediaError> {
        let mut input = open(&info.path)?;
        keep_only(&mut input, audio.stream);
        let base = stream(&input, audio.stream)?.time_base();
        seek_sound(&mut input, info.start + from)?;
        Ok(Self::Copied {
            input,
            stream: audio.stream,
            base,
            from: (info.start + from).rescale(MICROS, base),
            length: length.rescale(MICROS, base),
        })
    }

    pub fn encode(
        info: &Info,
        audio: &AudioInfo,
        timeline: &Timeline,
        output: Output,
        name: &str,
        kbps: u32,
    ) -> Result<Self, MediaError> {
        let audio = EditedAudio::open(info, audio, timeline, output)?;
        let codec = encoder::find_by_name(name)
            .ok_or(ffmpeg::Error::EncoderNotFound)
            .while_(STEP)?;
        let base = Rational(1, audio.rate() as i32);
        let mut context = codec::Context::new_with_codec(codec);
        context.set_flags(codec::Flags::GLOBAL_HEADER);
        context.set_time_base(base);
        let mut encoder = context.encoder().audio().while_(STEP)?;
        encoder.set_rate(audio.rate() as i32);
        encoder.set_format(PLANAR);
        encoder.set_channel_layout(ChannelLayout::default(audio.channels() as i32));
        encoder.set_bit_rate(kbps as usize * 1000);
        Ok(Self::Encoded {
            audio: Box::new(audio),
            encoder: encoder.open_as(codec).while_(STEP)?,
            base,
        })
    }

    pub fn base(&self) -> Rational {
        match self {
            Self::Copied { base, .. } | Self::Encoded { base, .. } => *base,
        }
    }

    pub fn parameters(&self) -> Result<codec::Parameters, MediaError> {
        match self {
            Self::Copied {
                input,
                stream: index,
                ..
            } => Ok(stream(input, *index)?.parameters()),
            Self::Encoded { encoder, .. } => Ok(codec::Parameters::from(encoder)),
        }
    }

    /// Sends every packet. Stops early when nobody is listening any more.
    pub fn run(self, send: &PacketSender) {
        let result = match self {
            Self::Copied {
                input,
                stream,
                from,
                length,
                ..
            } => copy(input, stream, from, length, send),
            Self::Encoded { audio, encoder, .. } => encode(*audio, encoder, send),
        };
        if let Err(error) = result {
            // Nobody left to tell means the export has already stopped.
            let _ = send.send(Err(error));
        }
    }
}

fn copy(
    mut input: Input,
    stream: usize,
    from: i64,
    length: i64,
    send: &PacketSender,
) -> Result<(), MediaError> {
    while let Some(mut packet) = next_packet(&mut input, stream).while_("copying the sound")? {
        let Some(time) = packet.pts().map(|t| t - from) else {
            continue;
        };
        if time >= length {
            break;
        }
        // Keep the packet the cut falls in and one more as run-up.
        if time + 2 * packet.duration().max(1) <= 0 {
            continue;
        }
        packet.set_pts(Some(time));
        packet.set_dts(Some(time));
        if send.send(Ok(packet)).is_err() {
            break;
        }
    }
    Ok(())
}

fn encode(
    mut audio: EditedAudio,
    mut encoder: encoder::audio::Encoder,
    send: &PacketSender,
) -> Result<(), MediaError> {
    let (channels, rate) = (audio.channels(), audio.rate());
    let size = (encoder.frame_size() as usize).max(1) * channels;
    let mut waiting: Vec<f32> = Vec::new();
    let mut sent = 0;
    loop {
        let block = audio.next()?;
        let last = block.is_none();
        waiting.extend(block.unwrap_or_default());
        let ready = if last {
            waiting.len()
        } else {
            waiting.len() / size * size
        };
        for samples in waiting[..ready].chunks(size) {
            let count = samples.len() / channels;
            let mut frame =
                frame::Audio::new(PLANAR, count, ChannelLayout::default(channels as i32));
            frame.set_rate(rate);
            frame.set_pts(Some(sent));
            sent += count as i64;
            for channel in 0..channels {
                let to = frame.data_mut(channel).as_chunks_mut::<4>().0.iter_mut();
                for (to, from) in to.zip(samples.iter().skip(channel).step_by(channels)) {
                    *to = from.to_ne_bytes();
                }
            }
            encoder.send_frame(&frame).while_(STEP)?;
            if !pass_on(&mut encoder, send)? {
                return Ok(());
            }
        }
        waiting.drain(..ready);
        if last {
            encoder.send_eof().while_(STEP)?;
            pass_on(&mut encoder, send)?;
            return Ok(());
        }
    }
}

/// Sends the packets that are ready. False when nobody is listening any more.
fn pass_on(encoder: &mut encoder::audio::Encoder, send: &PacketSender) -> Result<bool, MediaError> {
    loop {
        let mut packet = Packet::empty();
        match encoder.receive_packet(&mut packet) {
            Ok(()) if send.send(Ok(packet)).is_err() => return Ok(false),
            Ok(()) => {}
            Err(AGAIN | ffmpeg::Error::Eof) => return Ok(true),
            Err(error) => return Err(error).while_(STEP),
        }
    }
}
