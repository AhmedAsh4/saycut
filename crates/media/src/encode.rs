//! H.264, made by the graphics card when it can and by Windows when it can't. FFmpeg's x264 is GPL, so it
//! isn't here, and OpenH264's patent cover only applies to Cisco's own download, so it is never picked.

use crate::error::While;
use crate::frames::Pixels;
use crate::video::AGAIN;
use crate::{MICROS, MediaError, quiet};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::{Dictionary, Packet, Rational, Rescale, codec, color, encoder, ffi, frame};
use saycut_core::Micros;
use std::collections::VecDeque;

const STEP: &str = "encoding";
/// Fine enough for every common frame rate, 29.97 included.
pub(crate) const TICKS: Rational = Rational(1, 90_000);
const SECONDS_PER_KEYFRAME: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Quality {
    /// Looks the same as the source, whatever size that takes.
    Good,
    Kbps(f64),
}

struct Choice {
    encoder: &'static str,
    always: &'static [(&'static str, &'static str)],
    good: &'static [(&'static str, &'static str)],
    limited: &'static [(&'static str, &'static str)],
}

/// Best first. Being listed doesn't mean it works here, so each is really opened.
const CHOICES: &[Choice] = &[
    Choice {
        encoder: "h264_amf",
        always: &[
            ("usage", "transcoding"),
            ("quality", "balanced"),
            ("profile", "high"),
        ],
        good: &[("rc", "cqp"), ("qp_i", "20"), ("qp_p", "22")],
        limited: &[("rc", "vbr_peak")],
    },
    Choice {
        encoder: "h264_nvenc",
        always: &[("preset", "p4"), ("profile", "high")],
        good: &[("rc", "vbr"), ("cq", "21"), ("b", "0")],
        limited: &[("rc", "vbr")],
    },
    Choice {
        encoder: "h264_qsv",
        always: &[("preset", "medium"), ("profile", "high")],
        good: &[("global_quality", "21")],
        limited: &[],
    },
    Choice {
        encoder: "h264_mf",
        always: &[],
        good: &[("rate_control", "quality"), ("quality", "80")],
        limited: &[("rate_control", "pc_vbr")],
    },
];

pub(crate) struct VideoEncoder {
    encoder: encoder::video::Encoder,
    pub name: &'static str,
    frame: frame::Video,
    /// (time, length) of frames whose packets haven't come out yet.
    lengths: VecDeque<(i64, i64)>,
}

impl VideoEncoder {
    /// `size` must be even.
    pub fn open(size: (u32, u32), fps: f64, quality: Quality) -> Result<Self, MediaError> {
        quiet();
        CHOICES
            .iter()
            .find_map(|choice| Self::try_open(choice, size, fps, quality).ok())
            .ok_or(MediaError::NoEncoder)
    }

    fn try_open(
        choice: &Choice,
        size: (u32, u32),
        fps: f64,
        quality: Quality,
    ) -> Result<Self, ffmpeg::Error> {
        let codec = encoder::find_by_name(choice.encoder).ok_or(ffmpeg::Error::EncoderNotFound)?;
        let mut context = codec::Context::new_with_codec(codec);
        context.set_flags(codec::Flags::GLOBAL_HEADER);
        context.set_time_base(TICKS);
        context.set_frame_rate(Some(Rational((fps * 1000.0).round() as i32, 1000).reduce()));
        let mut encoder = context.encoder().video()?;
        encoder.set_width(size.0);
        encoder.set_height(size.1);
        encoder.set_format(Pixel::NV12);
        encoder.set_aspect_ratio(Rational(1, 1));
        encoder.set_gop((fps * SECONDS_PER_KEYFRAME).round().max(1.0) as u32);
        encoder.set_max_b_frames(0);
        encoder.set_colorspace(color::Space::BT709);
        encoder.set_color_primaries(color::Primaries::BT709);
        encoder.set_color_transfer_characteristic(color::TransferCharacteristic::BT709);
        encoder.set_color_range(color::Range::MPEG);
        let mut options = Dictionary::new();
        let more = if quality == Quality::Good {
            choice.good
        } else {
            choice.limited
        };
        for (name, value) in choice.always.iter().chain(more) {
            options.set(name, value);
        }
        if let Quality::Kbps(kbps) = quality {
            let bits = (kbps * 1000.0) as usize;
            encoder.set_bit_rate(bits);
            encoder.set_max_bit_rate(bits * 3 / 2);
            // SAFETY: the context isn't open yet, and this is a plain setting: two seconds of buffer.
            unsafe {
                (*encoder.as_mut_ptr()).rc_buffer_size = (bits * 2).min(i32::MAX as usize) as i32
            };
        }
        Ok(Self {
            encoder: encoder.open_as_with(codec, options)?,
            name: choice.encoder,
            frame: frame::Video::new(Pixel::NV12, size.0, size.1),
            lengths: VecDeque::new(),
        })
    }

    pub fn parameters(&self) -> codec::Parameters {
        codec::Parameters::from(&self.encoder)
    }

    pub fn send(
        &mut self,
        at: Micros,
        until: Micros,
        pixels: &Pixels<'_>,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        // SAFETY: the frame is live and ours. If the encoder still holds its buffer, FFmpeg gives it another.
        let code = unsafe { ffi::av_frame_make_writable(self.frame.as_mut_ptr()) };
        if code < 0 {
            return Err(ffmpeg::Error::from(code)).while_(STEP);
        }
        let width = self.frame.width() as usize;
        for (i, &(from, from_stride)) in pixels.iter().enumerate() {
            let stride = self.frame.stride(i);
            for (to, from) in self
                .frame
                .data_mut(i)
                .chunks_mut(stride)
                .zip(from.chunks(from_stride))
            {
                to[..width].copy_from_slice(&from[..width]);
            }
        }
        let (at, until) = (at.rescale(MICROS, TICKS), until.rescale(MICROS, TICKS));
        self.frame.set_pts(Some(at));
        self.lengths.push_back((at, (until - at).max(1)));
        while let Err(error) = self.encoder.send_frame(&self.frame) {
            if error != AGAIN {
                return Err(error).while_(STEP);
            }
            self.pass_on(out)?;
        }
        self.pass_on(out)
    }

    pub fn finish(
        &mut self,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        self.encoder.send_eof().while_(STEP)?;
        self.pass_on(out)
    }

    fn pass_on(
        &mut self,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    if let Some(i) = self
                        .lengths
                        .iter()
                        .position(|(at, _)| Some(*at) == packet.pts())
                        && let Some((_, length)) = self.lengths.remove(i)
                    {
                        packet.set_duration(length);
                    }
                    out(packet)?;
                }
                Err(AGAIN | ffmpeg::Error::Eof) => return Ok(()),
                Err(error) => return Err(error).while_(STEP),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only one of these can be tested through an export, because the first that works is used.
    #[test]
    fn every_encoder_on_this_computer_makes_every_frame() {
        let mut worked = Vec::new();
        for choice in CHOICES {
            for quality in [Quality::Good, Quality::Kbps(800.0)] {
                let Ok(mut encoder) = VideoEncoder::try_open(choice, (640, 360), 30.0, quality)
                else {
                    continue;
                };
                let mut times = Vec::new();
                let mut out = |packet: Packet| {
                    assert!(packet.size() > 0);
                    times.push((packet.pts().unwrap(), packet.duration(), packet.is_key()));
                    Ok(())
                };
                for i in 0..90_i64 {
                    let luma = vec![(i * 2) as u8; 640 * 360];
                    let chroma = vec![128; 640 * 180];
                    let time = |i: i64| i * 1_000_000 / 30;
                    encoder
                        .send(
                            time(i),
                            time(i + 1),
                            &[(&luma, 640), (&chroma, 640)],
                            &mut out,
                        )
                        .unwrap();
                }
                encoder.finish(&mut out).unwrap();
                assert_eq!(times.len(), 90, "{} {quality:?}", choice.encoder);
                assert!(times[0].2 && times[0].0 == 0);
                assert!(
                    times
                        .windows(2)
                        .all(|w| w[0].0 < w[1].0 && (w[0].0 + w[0].1 - w[1].0).abs() <= 1)
                );
                assert!(!VideoEncoder::parameters(&encoder).id().name().is_empty());
                worked.push((choice.encoder, quality));
            }
        }
        println!("{worked:?}");
        assert!(
            worked.iter().any(|(name, _)| *name == "h264_mf"),
            "Windows' own encoder is the last resort"
        );
    }
}
