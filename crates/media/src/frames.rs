//! The edited video as a list of pictures in the order they show, and the pass that draws them.

use crate::video::{Decode, VideoFrame, VideoReader};
use crate::{BLINK, Info, MISSING, MediaError};
use saycut_core::{Micros, Orientation, Span, Timeline};
use saycut_render::{Look, Renderer, TargetKind};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;

/// Playing backwards holds at most this much picture in memory, and decodes long stretches in several goes.
const REVERSE_BYTES: usize = 256 << 20;
const REVERSE_FEWEST: usize = 8;
/// Decoded frames waiting for the graphics card.
const QUEUED: usize = 4;

/// A frame and when it shows in the edited video.
pub struct Shot {
    pub at: Micros,
    pub until: Micros,
    pub frame: VideoFrame,
}

/// The edited video's frames in playing order, from any moment on.
pub struct EditedFrames {
    reader: VideoReader,
    /// Kept stretches in playing order, each with how much is kept before it in the source.
    pieces: VecDeque<(Span, Micros)>,
    factor: f64,
    reversed: bool,
    total: Micros,
    /// Forwards: the frame to show next, once the piece has started.
    shown: Option<VideoFrame>,
    started: bool,
    /// Backwards: decoded frames, the last one to show first. `end` is where the ones before them stop.
    window: VecDeque<(Span, VideoFrame)>,
    end: Option<Micros>,
}

impl EditedFrames {
    /// Starts at `from`, a moment of the edited video.
    pub fn new(reader: VideoReader, timeline: &Timeline, from: Micros) -> Self {
        let mut total = 0;
        let mut pieces = VecDeque::new();
        for span in &timeline.segments {
            if timeline.reversed {
                pieces.push_front((*span, total))
            } else {
                pieces.push_back((*span, total))
            }
            total += span.len();
        }
        let from = ((from as f64 * timeline.factor) as Micros).clamp(0, total);
        while let Some((span, before)) = pieces.front_mut() {
            // What is left of the piece once everything before `from` is gone.
            let gone = if timeline.reversed {
                *before + span.len() - (total - from)
            } else {
                from - *before
            };
            if gone < span.len() {
                match timeline.reversed {
                    _ if gone <= 0 => {}
                    true => span.to -= gone,
                    false => (span.from, *before) = (span.from + gone, from),
                }
                break;
            }
            pieces.pop_front();
        }
        Self {
            reader,
            pieces,
            factor: timeline.factor,
            reversed: timeline.reversed,
            total,
            shown: None,
            started: false,
            window: VecDeque::new(),
            end: None,
        }
    }

    /// Gives the decoder back, warmed up for the next job.
    pub fn into_reader(self) -> VideoReader {
        self.reader
    }

    /// The next frame that is still on screen after `now`. Skipping late ones saves copying them.
    pub fn next(&mut self, now: Micros) -> Result<Option<Shot>, MediaError> {
        while let Some(&(span, before)) = self.pieces.front() {
            let found = if self.reversed {
                self.backwards(span)?
            } else {
                self.forwards(span)?
            };
            if let Some((part, frame)) = found {
                let kept = |t: Micros| before + t - span.from;
                let (a, b) = (kept(part.from), kept(part.to));
                let (a, b) = if self.reversed {
                    (self.total - b, self.total - a)
                } else {
                    (a, b)
                };
                let view = |t: Micros| (t as f64 / self.factor).round() as Micros;
                let (at, until) = (view(a), view(b));
                if until <= now {
                    continue;
                }
                let frame = self.reader.download(frame)?;
                return Ok(Some(Shot { at, until, frame }));
            }
            self.pieces.pop_front();
            (self.started, self.shown, self.end) = (false, None, None);
        }
        Ok(None)
    }

    fn forwards(&mut self, span: Span) -> Result<Option<(Span, VideoFrame)>, MediaError> {
        let first = !self.started;
        if first {
            self.reader.seek(span.from)?;
            self.shown = self.reader.next()?;
            self.started = true;
            if self.shown.is_none() {
                return Err(MediaError::Damaged(span.from));
            }
        }
        while let Some(frame) = self.shown.take() {
            if frame.time >= span.to - BLINK && !first {
                return Ok(None);
            }
            self.shown = self.reader.next()?;
            if self.shown.is_none() {
                reaches(&frame, span.to)?;
            }
            let to = self
                .shown
                .as_ref()
                .map_or(span.to, |next| next.time.min(span.to));
            // A piece always starts with a picture, even when its first frame is a little late.
            let from = if first {
                span.from
            } else {
                frame.time.max(span.from)
            };
            if to - from >= BLINK {
                return Ok(Some((Span { from, to }, frame)));
            }
        }
        Ok(None)
    }

    fn backwards(&mut self, span: Span) -> Result<Option<(Span, VideoFrame)>, MediaError> {
        if self.window.is_empty() {
            let end = self.end.unwrap_or(span.to);
            if end - span.from < BLINK {
                return Ok(None);
            }
            self.fill(Span {
                from: span.from,
                to: end,
            })?;
            self.end = self.window.front().map(|(part, _)| part.from);
        }
        Ok(self.window.pop_back())
    }

    /// Decodes the last frames of a stretch, as many as fit in memory.
    fn fill(&mut self, span: Span) -> Result<(), MediaError> {
        self.reader.seek(span.to - BLINK)?;
        let mut frame = self.reader.next()?;
        while let Some(shown) = frame {
            frame = self.reader.next()?;
            if frame.is_none() {
                reaches(&shown, span.to)?;
            }
            let next = frame.as_ref().map_or(span.to, |n| n.time);
            let part = Span {
                from: shown.time.max(span.from),
                to: next.min(span.to),
            };
            if part.len() >= BLINK {
                let shown = self.reader.download(shown)?;
                let most = (REVERSE_BYTES / shown.bytes().max(1)).max(REVERSE_FEWEST);
                self.window.push_back((part, shown));
                if self.window.len() > most {
                    self.window.pop_front();
                }
            }
            if next >= span.to - BLINK {
                break;
            }
        }
        if self.window.is_empty() {
            return Err(MediaError::Damaged(span.from));
        }
        Ok(())
    }
}

/// Holding the last frame hides a fraction of a second. More than that, and part of the video is gone.
fn reaches(last: &VideoFrame, to: Micros) -> Result<(), MediaError> {
    let end = last.time + last.length;
    if end < to - MISSING {
        Err(MediaError::Damaged(end))
    } else {
        Ok(())
    }
}

/// Everything needed to draw an edited video from start to end.
pub(crate) struct Pass<'a> {
    pub info: &'a Info,
    pub timeline: &'a Timeline,
    /// The turn to apply while drawing. None when the file keeps its own.
    pub stored: Orientation,
    pub decode: Decode,
    pub kind: TargetKind,
    pub size: (u32, u32),
    /// Frames are dropped to stay on this rate. `None` keeps each one at its own time.
    pub fps: Option<f64>,
    pub cancel: &'a AtomicBool,
}

pub(crate) type Pixels<'a> = [(&'a [u8], usize)];

impl Pass<'_> {
    /// Calls `sink` with (from, until, pixels) for each frame, in order. Decoding runs on its own thread.
    pub fn run(
        &self,
        renderer: &mut Renderer,
        look: impl Fn(Micros) -> Look,
        mut sink: impl FnMut(Micros, Micros, &Pixels<'_>) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        std::thread::scope(|scope| {
            let (sender, shots) = sync_channel(QUEUED);
            scope.spawn(move || {
                let send = |shot| sender.send(shot).is_ok();
                if let Err(error) = self.decode_all(&send) {
                    // Nobody left to tell means the export has already stopped.
                    send(Err(error));
                }
            });
            let mut target = renderer.target(self.kind, self.size);
            let mut times = VecDeque::new();
            for shot in shots {
                let shot = shot?;
                if self.cancel.load(Ordering::Relaxed) {
                    return Err(MediaError::Cancelled);
                }
                let planes = shot
                    .frame
                    .planes(self.stored)
                    .ok_or(MediaError::UnknownCodec)?;
                renderer.upload(&planes);
                renderer.draw(&look(shot.at), &mut target)?;
                times.push_back((shot.at, shot.until));
                if target.is_full()
                    && let Some((at, until)) = times.pop_front()
                {
                    renderer
                        .read(&mut target, |pixels| sink(at, until, pixels))?
                        .transpose()?;
                }
            }
            for (at, until) in times {
                renderer
                    .read(&mut target, |pixels| sink(at, until, pixels))?
                    .transpose()?;
            }
            Ok(())
        })
    }

    /// Stops early when `send` says the other end has hung up.
    fn decode_all(
        &self,
        send: &impl Fn(Result<Shot, MediaError>) -> bool,
    ) -> Result<(), MediaError> {
        let reader = VideoReader::open(self.info, self.decode)?;
        let mut frames = EditedFrames::new(reader, self.timeline, 0);
        let mut pace = Pace {
            fps: self.fps,
            next: 0,
            duration: self.timeline.duration(),
        };
        while let Some(shot) = frames.next(Micros::MIN)? {
            if let Some(shot) = pace.keep(shot)
                && !send(Ok(shot))
            {
                break;
            }
        }
        Ok(())
    }
}

/// Picks the frame on screen at each tick of a steady rate.
struct Pace {
    fps: Option<f64>,
    next: i64,
    duration: Micros,
}

impl Pace {
    fn keep(&mut self, shot: Shot) -> Option<Shot> {
        let (at, until) = self.tick(shot.at, shot.until)?;
        Some(Shot { at, until, ..shot })
    }

    fn tick(&mut self, from: Micros, to: Micros) -> Option<(Micros, Micros)> {
        let Some(fps) = self.fps else {
            return Some((from, to));
        };
        let step = 1_000_000.0 / fps;
        let tick = ((from as f64 / step - 0.01).ceil() as i64).max(self.next);
        let at = (tick as f64 * step).round() as Micros;
        // The same tolerance as above, so a frame that ends on a tick never beats the one that starts there.
        if at as f64 >= to as f64 - step * 0.01 {
            return None;
        }
        self.next = tick + 1;
        // The last one stays up until the end.
        let last = at as f64 + step * 1.5 >= self.duration as f64;
        Some((
            at,
            if last {
                self.duration
            } else {
                at + step as Micros
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubling_the_speed_keeps_every_second_frame() {
        // Times rounded the way a sped-up video rounds them.
        let time = |n: i64| ((n as f64 / 30.0 * 1e6).round() / 2.0).round() as Micros;
        let mut pace = Pace {
            fps: Some(30.0),
            next: 0,
            duration: time(120),
        };
        let kept: Vec<i64> = (0..120)
            .filter(|n| pace.tick(time(*n), time(n + 1)).is_some())
            .collect();
        assert_eq!(kept, (0..60).map(|n| n * 2).collect::<Vec<i64>>());
    }
}
