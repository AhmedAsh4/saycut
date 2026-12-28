//! What the finished video looks like: shape, size, sound and bitrate. Numbers only, so the preview,
//! the export and `dry_run` all read the same answer.

use crate::action::{Effect, Fit, Format, Turn};
use crate::edits::{Edit, EditKind};
use crate::error::EditError;
use crate::time::{Micros, SECOND};
use crate::timeline::Timeline;

const GIF_LONGEST: Micros = 20 * SECOND + SECOND / 20;
const GIF_SHORT_SIDE: u32 = 360;
/// Bars make the canvas bigger than the picture. Its short side stops here, or at the source's own.
const LARGEST_SHORT_SIDE: u32 = 1080;
const GIF_FPS: u32 = 12;
const LOW_BITRATE_FPS: u32 = 15;
const BYTES_PER_MB: f64 = 1_048_576.0;

/// The opened video. `width` and `height` are as shown, after any rotation stored in the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Source {
    pub duration: Micros,
    pub width: u32,
    pub height: u32,
    pub audio: bool,
}

/// Quarter turns clockwise, then a left-right mirror.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Orientation {
    pub quarter_turns: u8,
    pub mirrored: bool,
}

impl Orientation {
    pub fn then(self, turn: Turn) -> Self {
        let clockwise = match turn {
            Turn::Mirror => {
                return Self {
                    mirrored: !self.mirrored,
                    ..self
                };
            }
            Turn::Right => 1,
            Turn::UpsideDown => 2,
            Turn::Left => 3,
        };
        // Turning a mirrored picture clockwise is turning it the other way before the mirror.
        let turns = if self.mirrored {
            4 - clockwise
        } else {
            clockwise
        };
        Self {
            quarter_turns: (self.quarter_turns + turns) % 4,
            ..self
        }
    }
}

/// Part of the turned picture, as fractions of its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub orientation: Orientation,
    pub crop: Rect,
    /// The picture in pixels, centred on the canvas. They differ only when there are bars.
    pub picture: (u32, u32),
    pub canvas: (u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bitrate {
    pub video_kbps: f64,
    pub audio_kbps: u32,
    pub limit_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Output {
    /// `None` is an ordinary video.
    pub format: Option<Format>,
    pub duration: Micros,
    pub frame: Frame,
    pub max_fps: Option<u32>,
    pub black_and_white: bool,
    /// Length of each fade, 0 for none.
    pub fade_in: Micros,
    pub fade_out: Micros,
    pub audio: bool,
    pub volume: f64,
    pub bitrate: Option<Bitrate>,
}

impl Output {
    pub(crate) fn plan(
        list: &[Edit],
        timeline: &Timeline,
        source: Source,
        squeeze: f64,
    ) -> Result<Self, EditError> {
        let duration = timeline.duration();
        let has = |effect| list.iter().any(|e| e.kind == EditKind::Effect(effect));
        let mut format = None;
        let (mut percent, mut limit, mut height, mut shape) = (100.0, None, None, None);
        let mut orientation = Orientation::default();
        for edit in list {
            match edit.kind {
                EditKind::Export(f) => format = Some(f),
                EditKind::Volume { percent: p } => percent = p,
                EditKind::Compress { mb } => limit = Some(mb),
                EditKind::Resize { height: h } => height = Some(h),
                EditKind::Reframe { ratio, fit, x, y } => shape = Some((ratio.value(), fit, x, y)),
                EditKind::Turn(turn) => orientation = orientation.then(turn),
                EditKind::Range { .. } | EditKind::Speed { .. } | EditKind::Effect(_) => {}
            }
        }
        let audio = source.audio && percent > 0.0 && format != Some(Format::Gif);
        if format == Some(Format::Mp3) && !audio {
            return Err(EditError::NoSound);
        }
        if format == Some(Format::Gif) && duration > GIF_LONGEST {
            return Err(EditError::GifTooLong);
        }
        let bitrate = limit
            .filter(|_| format.is_none())
            .map(|mb| Bitrate::for_limit(mb, duration, audio, squeeze));
        let kbps = bitrate.map(|b| b.video_kbps);
        let own = LARGEST_SHORT_SIDE.max(source.width.min(source.height));
        let caps = [
            height,
            kbps.and_then(short_side_for),
            (format == Some(Format::Gif)).then_some(GIF_SHORT_SIDE),
        ];
        let fade = SECOND.min(duration / 3);
        Ok(Self {
            format,
            duration,
            frame: Frame::plan(
                source,
                orientation,
                shape,
                caps.into_iter().flatten().fold(own, u32::min),
            ),
            max_fps: match (format, kbps) {
                (Some(Format::Gif), _) => Some(GIF_FPS),
                (_, Some(kbps)) if kbps < 120.0 => Some(LOW_BITRATE_FPS),
                _ => None,
            },
            black_and_white: has(Effect::BlackAndWhite),
            fade_in: if has(Effect::FadeIn) { fade } else { 0 },
            fade_out: if has(Effect::FadeOut) { fade } else { 0 },
            audio,
            volume: percent / 100.0,
            bitrate,
        })
    }
}

impl Output {
    /// How far the fades let picture and sound through at a moment: 1 is all, 0 is none.
    pub fn fade(&self, at: Micros) -> f64 {
        let part = |time: Micros, fade: Micros| {
            if fade > 0 {
                (time as f64 / fade as f64).clamp(0.0, 1.0)
            } else {
                1.0
            }
        };
        part(at, self.fade_in).min(part(self.duration - at, self.fade_out))
    }
}

impl Bitrate {
    fn for_limit(mb: f64, duration: Micros, audio: bool, squeeze: f64) -> Self {
        let seconds = duration.max(1) as f64 / SECOND as f64;
        // Kilobits per second that fill the limit. 6% is left for the container.
        let total = mb * 8192.0 / seconds;
        let audio_kbps = match total {
            _ if !audio => 0,
            t if t < 160.0 => 32,
            t if t < 700.0 => 64,
            _ => 128,
        };
        Self {
            video_kbps: ((total * 0.94 - f64::from(audio_kbps)) * squeeze).max(20.0),
            audio_kbps,
            limit_bytes: (mb * BYTES_PER_MB) as u64,
        }
    }
}

/// A small sharp picture beats a large blocky one.
fn short_side_for(kbps: f64) -> Option<u32> {
    match kbps {
        k if k < 120.0 => Some(240),
        k if k < 300.0 => Some(360),
        k if k < 700.0 => Some(480),
        k if k < 1500.0 => Some(720),
        _ => None,
    }
}

impl Frame {
    /// The same picture drawn at another size, for previews and stills.
    pub fn scaled(self, by: f64) -> Self {
        let scale = |(w, h): (u32, u32)| {
            let side = |side: u32| ((f64::from(side) * by / 2.0) as u32 * 2).max(2);
            (side(w), side(h))
        };
        Self {
            picture: scale(self.picture),
            canvas: scale(self.canvas),
            ..self
        }
    }

    fn plan(
        source: Source,
        orientation: Orientation,
        shape: Option<(f64, Fit, f64, f64)>,
        short_side: u32,
    ) -> Self {
        let (mut w, mut h) = (f64::from(source.width), f64::from(source.height));
        if orientation.quarter_turns % 2 == 1 {
            (w, h) = (h, w);
        }
        let mut crop = Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let mut canvas = None;
        match shape {
            Some((ratio, Fit::Crop, x, y)) => {
                let (cw, ch) = if w / h > ratio {
                    (even(h * ratio), even(h))
                } else {
                    (even(w), even(w / ratio))
                };
                let (cw, ch) = (cw.min(w), ch.min(h));
                crop = Rect {
                    x: x * (1.0 - cw / w),
                    y: y * (1.0 - ch / h),
                    width: cw / w,
                    height: ch / h,
                };
                (w, h) = (cw, ch);
            }
            Some((ratio, Fit::Pad, ..)) => {
                canvas = Some(if w / h > ratio {
                    (w, w / ratio)
                } else {
                    (h * ratio, h)
                })
            }
            None => {}
        }
        let (cw, ch) = canvas.unwrap_or((w, h));
        // Only ever smaller: asking for 1080p doesn't invent detail.
        let scale = (f64::from(short_side) / cw.min(ch)).min(1.0);
        let size = |w: f64, h: f64| (even(w * scale) as u32, even(h * scale) as u32);
        Self {
            orientation,
            crop,
            picture: size(w, h),
            canvas: size(cw, ch),
        }
    }
}

/// Video codecs need even sizes.
fn even(size: f64) -> f64 {
    ((size / 2.0).round() * 2.0).max(2.0)
}
