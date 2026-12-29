//! Saving. Takes the cheapest way that is still correct: copy, copy and re-encode the edges, or re-encode.

use crate::copy::{CANT_JOIN, Cutter, Piece, check_joins, fits_mp4, for_mp4, matching_encoder};
use crate::encode::{Quality, TICKS, VideoEncoder};
use crate::file::Partial;
use crate::frames::Pass;
use crate::gif::{GifEncoder, Palette};
use crate::mux::Muxer;
use crate::sound::Sound;
use crate::{Decode, Info, MediaError};
use ffmpeg_next::codec;
use saycut_core::{
    Bitrate, EditKind, Edits, Format, Frame, Micros, Orientation, Output, Rect, Span, Timeline,
};
use saycut_render::{Gpu, Look, Renderer, TargetKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Goes at a size limit before giving up and saying so.
const TRIES: u32 = 4;
/// Aimed a little under the limit on every retry.
const MARGIN: f64 = 0.96;
const AAC_KBPS_PER_CHANNEL: u32 = 96;
const MP3_KBPS: u32 = 192;
const BYTES_PER_MB: f64 = 1_048_576.0;
const LEAST_MP3_KBPS: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Every packet is the original.
    Copy,
    /// Only the frames between a cut and the nearest keyframe are encoded again.
    SmartCut,
    Encode,
    /// No picture at all.
    SoundOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    /// The real name, which has a number when the one asked for was taken.
    pub path: PathBuf,
    pub bytes: u64,
    pub duration: Micros,
    /// `None` for sound only.
    pub size: Option<(u32, u32)>,
    pub route: Route,
    /// Which encoder made the picture, if any did.
    pub encoder: Option<&'static str>,
    /// The size limit that couldn't be met, in bytes.
    pub missed_limit: Option<u64>,
}

/// What an export would do, worked out without saving anything.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub route: Route,
    pub duration: Micros,
    /// `None` for sound only.
    pub size: Option<(u32, u32)>,
    /// A guess. How well a picture compresses isn't known until it is encoded.
    pub bytes: u64,
}

/// Work decided before anything is written.
enum Work {
    Copy(Vec<Piece>),
    SmartCut(Vec<Piece>),
    Encode,
    SoundOnly,
}

struct Job<'a> {
    info: &'a Info,
    timeline: Timeline,
    output: Output,
    path: &'a Path,
    decode: Decode,
    /// The most bytes the file may have, and how much tighter than that to aim. Below 1 after a go that was too big.
    limit: Option<u64>,
    squeeze: f64,
    cancel: &'a AtomicBool,
}

/// Plans an export the same way `export` does, but writes nothing.
pub fn plan(info: &Info, edits: &Edits) -> Result<Plan, MediaError> {
    let output = edits.output(1.0)?;
    let route = match work(info, edits, &output)? {
        Work::Copy(_) => Route::Copy,
        Work::SmartCut(_) => Route::SmartCut,
        Work::Encode => Route::Encode,
        Work::SoundOnly => Route::SoundOnly,
    };
    let limit = size_limit(edits);
    let guess = guess(info, edits, &output, route);
    Ok(Plan {
        route,
        duration: output.duration,
        size: size(info, &output, route),
        bytes: limit.map_or(guess, |limit| guess.min(limit)),
    })
}

fn guess(info: &Info, edits: &Edits, output: &Output, route: Route) -> u64 {
    /// Measured on ordinary clips. Noise makes it more, flat colour less.
    const GIF_BYTES_PER_PIXEL: f64 = 0.5;
    let seconds = output.duration as f64 / 1e6;
    let kept: Micros = edits.timeline().segments.iter().map(|s| s.len()).sum();
    let share = info.bytes as f64 * kept as f64 / info.duration as f64;
    let (width, height) = output.frame.picture;
    let pixels = f64::from(width) * f64::from(height);
    let bytes = match (route, output.format, output.bitrate) {
        (Route::SoundOnly, ..) => f64::from(MP3_KBPS) * 125.0 * seconds,
        (Route::Copy | Route::SmartCut, ..) => share,
        (Route::Encode, Some(Format::Gif), _) => {
            let fps = output.max_fps.map_or(info.fps, f64::from).min(info.fps);
            pixels * fps * seconds * GIF_BYTES_PER_PIXEL
        }
        (Route::Encode, _, rate) => {
            // Encoded to look the same, so it costs about what the original did for each pixel.
            let original = f64::from(info.width) * f64::from(info.height);
            // Speeding up drops frames. Slowing down shows the same ones for longer.
            let shown = kept.min(output.duration) as f64 / kept as f64;
            // Slowed down, the sound really gets longer.
            let longer = (output.duration - kept).max(0) as f64 / 1e6;
            let sound = info
                .audio
                .as_ref()
                .filter(|_| output.audio)
                .map_or(0.0, |a| {
                    let ours = f64::from(AAC_KBPS_PER_CHANNEL * a.channels.min(2)) * 125.0;
                    let theirs = a.bits as f64 / 8.0;
                    longer * if theirs > 0.0 { theirs.min(ours) } else { ours }
                });
            let same = share * shown * (pixels / original).min(1.0) + sound;
            let most = |b: Bitrate| (b.video_kbps + f64::from(b.audio_kbps)) * 125.0 * seconds;
            rate.map_or(same, |rate| same.min(most(rate)))
        }
    };
    bytes as u64
}

fn size(info: &Info, output: &Output, route: Route) -> Option<(u32, u32)> {
    match route {
        Route::SoundOnly => None,
        Route::Copy | Route::SmartCut => Some((info.width, info.height)),
        Route::Encode => Some(output.frame.canvas),
    }
}

fn size_limit(edits: &Edits) -> Option<u64> {
    edits.list().iter().find_map(|edit| match edit.kind {
        EditKind::Compress { mb } => Some((mb * BYTES_PER_MB) as u64),
        _ => None,
    })
}

/// The quicker way to decode for an export. Pictures from the graphics card have to be copied back one at a time, so
/// a processor with threads to spare beats it: 18.6 times real time instead of 10.6 with 12 threads and an RX 9070.
/// Only measured for H.264, and smaller processors need all they have.
pub fn best_decode(info: &Info) -> Decode {
    const PLENTY: usize = 12;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if info.codec == codec::Id::H264 && threads >= PLENTY {
        Decode::Software
    } else {
        Decode::Hardware
    }
}

/// Saves the edited video at `to`, or at a numbered name beside it when that is taken.
/// `progress` goes from 0 to 1. Setting `cancel` stops it and removes the unfinished file.
pub fn export(
    info: &Info,
    edits: &Edits,
    to: &Path,
    gpu: Option<&Gpu>,
    decode: Decode,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<Done, MediaError> {
    let mut output = edits.output(1.0)?;
    let extension = match output.format {
        None => "mp4",
        Some(Format::Gif) => "gif",
        Some(Format::Mp3) => "mp3",
    };
    let mut decode = decode;
    let limit = size_limit(edits);
    let mut plan = work(info, edits, &output)?;
    let file = Partial::claim(&to.with_extension(extension))?;
    let mut renderer: Option<Renderer> = None;
    let (mut squeeze, mut furthest) = (1.0, 0.0);
    for attempt in 1.. {
        let job = Job {
            info,
            timeline: edits.timeline(),
            output,
            path: file.path(),
            decode,
            limit,
            squeeze,
            cancel,
        };
        let mut step = |at: Micros| {
            furthest = f64::max(
                furthest,
                (at as f64 / output.duration as f64).clamp(0.0, 1.0),
            );
            progress(furthest);
            if cancel.load(Ordering::Relaxed) {
                Err(MediaError::Cancelled)
            } else {
                Ok(())
            }
        };
        let needs_card = !matches!(plan, Work::Copy(_) | Work::SoundOnly);
        if needs_card && renderer.is_none() {
            renderer = Some(match gpu {
                Some(gpu) => Renderer::new(gpu),
                None => Renderer::new(&Gpu::headless()?),
            });
        }
        let result = match (&mut plan, &mut renderer) {
            (Work::SoundOnly, _) => job.sound_only(&mut step).map(|()| (Route::SoundOnly, None)),
            (Work::Copy(pieces), _) => job
                .join(pieces, None, &mut step)
                .map(|_| (Route::Copy, None)),
            (Work::SmartCut(pieces), Some(renderer)) => job
                .join(pieces, Some(renderer), &mut step)
                .map(|name| (Route::SmartCut, name)),
            (_, Some(renderer)) if output.format == Some(Format::Gif) => job
                .gif(renderer, &mut step)
                .map(|()| (Route::Encode, Some("gif"))),
            (_, Some(renderer)) => job
                .encode(renderer, &mut step)
                .map(|name| (Route::Encode, Some(name))),
            (_, None) => Err(MediaError::Render(saycut_render::RenderError::NoGpu)),
        };
        let (route, encoder) = match result {
            Ok(done) => done,
            // The pieces wouldn't join. Encoding everything always works.
            Err(MediaError::Internal(..)) if matches!(plan, Work::Copy(_) | Work::SmartCut(_)) => {
                plan = Work::Encode;
                continue;
            }
            // Some drivers decode but can't hand the picture over.
            Err(MediaError::Internal(..)) if decode == Decode::Hardware => {
                decode = Decode::Software;
                continue;
            }
            Err(error) => return Err(error),
        };
        let bytes = file.bytes();
        let missed_limit = limit.filter(|limit| bytes > *limit);
        if let Some(limit) = missed_limit
                        && attempt < TRIES
            // A GIF has no quality to turn down.
            && output.format != Some(Format::Gif)
        {
            squeeze *= limit as f64 / bytes as f64 * MARGIN;
            output = edits.output(squeeze)?;
            // Copies are as big as they are. Only encoding can shrink them.
            if matches!(plan, Work::Copy(_) | Work::SmartCut(_)) {
                plan = Work::Encode;
            }
            continue;
        }
        progress(1.0);
        return Ok(Done {
            path: file.finish(),
            bytes,
            duration: output.duration,
            size: size(info, &output, route),
            route,
            encoder,
            missed_limit,
        });
    }
    Err(MediaError::Cancelled)
}

fn work(info: &Info, edits: &Edits, output: &Output) -> Result<Work, MediaError> {
    if output.format == Some(Format::Mp3) {
        return Ok(Work::SoundOnly);
    }
    let picture_untouched = edits.list().iter().all(|edit| match edit.kind {
        EditKind::Range { .. } | EditKind::Volume { .. } => true,
        EditKind::Compress { .. } => output.bitrate.is_none_or(|b| info.bytes <= b.limit_bytes),
        _ => false,
    });
    if !picture_untouched || !fits_mp4(info.codec) {
        return Ok(Work::Encode);
    }
    let mut cutter = Cutter::open(info)?;
    let mut pieces = Vec::new();
    for span in edits.timeline().segments {
        pieces.extend(cutter.pieces(span)?);
    }
    let copied = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Copy { .. }))
        .count();
    if copied == pieces.len() {
        return Ok(Work::Copy(pieces));
    }
    if copied == 0 {
        return Ok(Work::Encode);
    }
    Ok(match matching_encoder(info)? {
        Some(_) => Work::SmartCut(pieces),
        None => Work::Encode,
    })
}

type Step<'a> = dyn FnMut(Micros) -> Result<(), MediaError> + 'a;

impl Job<'_> {
    /// The original sound when nothing about it changes and there is no join in it, otherwise encoded.
    /// Copied packets are 21 ms each, so copying across joins would slowly pull sound and picture apart.
    fn sound(&self) -> Result<Option<Sound>, MediaError> {
        let Some(audio) = self.info.audio.as_ref().filter(|_| self.output.audio) else {
            return Ok(None);
        };
        let (timeline, output) = (&self.timeline, &self.output);
        let unchanged = timeline.factor == 1.0
            && !timeline.reversed
            && output.volume == 1.0
            && output.fade_in + output.fade_out == 0
            && audio.id == codec::Id::AAC;
        let small = self.squeeze == 1.0
            && output
                .bitrate
                .is_none_or(|b| self.info.bytes <= b.limit_bytes);
        if let ([span], true, true) = (&timeline.segments[..], unchanged, small) {
            return Sound::copy(self.info, audio, span.from, span.len()).map(Some);
        }
        let kbps = output
            .bitrate
            .map_or(AAC_KBPS_PER_CHANNEL * audio.channels.min(2), |b| {
                b.audio_kbps
            });
        Sound::encode(self.info, audio, timeline, self.output, "aac", kbps).map(Some)
    }

    fn sound_only(&self, step: &mut Step<'_>) -> Result<(), MediaError> {
        let audio = self
            .info
            .audio
            .as_ref()
            .ok_or(MediaError::Edit(saycut_core::EditError::NoSound))?;
        let seconds = self.output.duration as f64 / 1e6;
        let fits =
            |bytes: u64| (bytes as f64 * 8.0 / 1000.0 / seconds * MARGIN * self.squeeze) as u32;
        let kbps = self.limit.map_or(MP3_KBPS, |limit| {
            fits(limit).clamp(LEAST_MP3_KBPS, MP3_KBPS)
        });
        let sound = Sound::encode(
            self.info,
            audio,
            &self.timeline,
            self.output,
            "libmp3lame",
            kbps,
        )?;
        std::thread::scope(|scope| {
            let mut muxer = Muxer::start(scope, self.path, "mp3", None, Some(sound))?;
            while muxer.sound()? {
                step(muxer.heard())?;
            }
            muxer.finish()
        })
    }

    fn encode(
        &self,
        renderer: &mut Renderer,
        step: &mut Step<'_>,
    ) -> Result<&'static str, MediaError> {
        let output = &self.output;
        let rate = self.info.fps * self.timeline.factor;
        // Speeding up shows more frames per second than the video ever had. Nobody needs those.
        let most = output
            .max_fps
            .map_or(self.info.fps, |most| self.info.fps.min(f64::from(most)));
        let fps = (rate > most + 0.01).then_some(most);
        let quality = output
            .bitrate
            .map_or(Quality::Good, |b| Quality::Kbps(b.video_kbps));
        let size = output.frame.canvas;
        let mut encoder = VideoEncoder::open(size, fps.unwrap_or(rate).clamp(1.0, 240.0), quality)?;
        let sound = self.sound()?;
        std::thread::scope(|scope| {
            let track = Some((encoder.parameters(), TICKS));
            let mut muxer = Muxer::start(scope, self.path, "mp4", track, sound)?;
            self.pass(
                &self.timeline,
                self.info.stored,
                TargetKind::Nv12,
                size,
                fps,
            )
            .run(
                renderer,
                |at| self.look(at),
                |at, until, pixels| {
                    step(at)?;
                    encoder.send(at, until, pixels, &mut |packet| muxer.video(packet))
                },
            )?;
            encoder.finish(&mut |packet| muxer.video(packet))?;
            muxer.finish()
        })?;
        Ok(encoder.name)
    }

    fn gif(&self, renderer: &mut Renderer, step: &mut Step<'_>) -> Result<(), MediaError> {
        let size = self.output.frame.canvas;
        let fps = self.output.max_fps.map(f64::from);
        let pass = self.pass(
            &self.timeline,
            self.info.stored,
            TargetKind::Rgba,
            size,
            fps,
        );
        let mut palette = Palette::new(size)?;
        pass.run(
            renderer,
            |at| self.look(at),
            |at, _, pixels| {
                step(at / 2)?;
                palette.add(at, pixels)
            },
        )?;
        let mut encoder = GifEncoder::open(size, &palette.finish()?)?;
        std::thread::scope(|scope| {
            let mut muxer =
                Muxer::start(scope, self.path, "gif", Some(encoder.parameters()), None)?;
            pass.run(
                renderer,
                |at| self.look(at),
                |at, until, pixels| {
                    step((self.output.duration + at) / 2)?;
                    encoder.send(at, until, pixels, &mut |packet| muxer.video(packet))
                },
            )?;
            encoder.finish(&mut |packet| muxer.video(packet))?;
            muxer.finish()
        })
    }

    /// Writes pieces one after another. Without a renderer every piece must be a copy.
    fn join(
        &self,
        pieces: &[Piece],
        mut renderer: Option<&mut Renderer>,
        step: &mut Step<'_>,
    ) -> Result<Option<&'static str>, MediaError> {
        let mut cutter = Cutter::open(self.info)?;
        let (parameters, base) = cutter.parameters()?;
        let sound = self.sound()?;
        let size = self.info.coded;
        let mut name = None;
        let mut joins = Vec::new();
        std::thread::scope(|scope| {
            let mut muxer = Muxer::start(scope, self.path, "mp4", Some((parameters, base)), sound)?;
            let mut at = 0;
            for piece in pieces {
                if at > 0 {
                    joins.push(at);
                }
                let span = match (*piece, &mut renderer) {
                    (Piece::Copy { key, span }, _) => {
                        cutter.copy(key, span, at, &mut muxer, step)?;
                        span
                    }
                    (Piece::Encode(span), Some(renderer)) => {
                        // A finished encoder can't start again. Checked every time, because only one that
                        // still matches the original makes pictures the rest of the file can play.
                        let mut encoder = matching_encoder(self.info)
                            .ok()
                            .flatten()
                            .ok_or(CANT_JOIN)?;
                        name = Some(encoder.name);
                        let mut write = |packet: ffmpeg_next::Packet| {
                            let mut packet = for_mp4(&packet);
                            packet.rescale_ts(TICKS, base);
                            muxer.video(packet)
                        };
                        let timeline = Timeline {
                            segments: vec![span],
                            factor: 1.0,
                            reversed: false,
                        };
                        // The file keeps its own turn, so these frames must stay as they are stored.
                        self.pass(
                            &timeline,
                            Orientation::default(),
                            TargetKind::Nv12,
                            size,
                            None,
                        )
                        .run(
                            renderer,
                            |_| untouched(size),
                            |from, until, pixels| {
                                step(at + from)?;
                                encoder.send(at + from, at + until, pixels, &mut write)
                            },
                        )?;
                        encoder.finish(&mut write)?;

                        span
                    }
                    (Piece::Encode(_), None) => return Err(MediaError::NoEncoder),
                };
                at += Span::len(span);
            }
            muxer.finish()
        })?;
        check_joins(self.path, &joins)?;
        Ok(name)
    }

    fn pass<'a>(
        &'a self,
        timeline: &'a Timeline,
        stored: Orientation,
        kind: TargetKind,
        size: (u32, u32),
        fps: Option<f64>,
    ) -> Pass<'a> {
        Pass {
            info: self.info,
            timeline,
            stored,
            decode: self.decode,
            kind,
            size,
            fps,
            cancel: self.cancel,
        }
    }

    fn look(&self, at: Micros) -> Look {
        look(&self.output, at)
    }
}

/// What the edits do to the picture at a moment. The preview uses this too.
pub fn look(output: &Output, at: Micros) -> Look {
    Look {
        frame: output.frame,
        black_and_white: output.black_and_white,
        brightness: output.fade(at),
    }
}

fn untouched(size: (u32, u32)) -> Look {
    let crop = Rect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
    let frame = Frame {
        orientation: Orientation::default(),
        crop,
        picture: size,
        canvas: size,
    };
    Look {
        frame,
        black_and_white: false,
        brightness: 1.0,
    }
}
