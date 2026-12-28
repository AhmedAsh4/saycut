//! Single frames as small JPEGs, drawn exactly the way an export would draw them.

use crate::error::While;
use crate::gif::picture;
use crate::{Decode, Info, MediaError, VideoReader, look};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{Packet, Rational, codec, encoder, ffi, frame};
use saycut_core::{Edits, Frame, Micros, Output};
use saycut_render::{Gpu, Renderer, TargetKind};
use std::sync::atomic::{AtomicBool, Ordering};

const STEP: &str = "making a picture";
const WIDEST: u32 = 512;
/// Only very tall videos reach this.
const TALLEST: u32 = 1024;
/// From 1, the best, to 31.
const JPEG_QUALITY: i32 = 4;

/// The edited video at each of these moments of it, at most 512 pixels wide.
pub fn stills(
    info: &Info,
    edits: &Edits,
    times: &[Micros],
    cancel: &AtomicBool,
) -> Result<Vec<Vec<u8>>, MediaError> {
    let output = edits.output(1.0)?;
    let output = Output {
        frame: smaller(output.frame),
        ..output
    };
    let mut renderer = Renderer::new(&Gpu::headless()?);
    let mut draw = |decode| draw_all(info, edits, &output, times, decode, &mut renderer, cancel);
    match draw(Decode::Hardware) {
        // Some drivers decode but can't hand the picture over.
        Err(MediaError::Internal(..)) => draw(Decode::Software),
        done => done,
    }
}

fn draw_all(
    info: &Info,
    edits: &Edits,
    output: &Output,
    times: &[Micros],
    decode: Decode,
    renderer: &mut Renderer,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<u8>>, MediaError> {
    let timeline = edits.timeline();
    let size = output.frame.canvas;
    let mut target = renderer.target(TargetKind::Rgba, size);
    let mut reader = VideoReader::open(info, decode)?;
    let mut draw = |at: Micros| {
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        let source = timeline.source_at(at);
        let shown = reader.at(source)?.ok_or(MediaError::Damaged(source))?;
        let planes = shown.planes(info.stored).ok_or(MediaError::UnknownCodec)?;
        renderer.upload(&planes);
        renderer.draw(&look(output, at), &mut target)?;
        renderer
            .read(&mut target, |pixels| jpeg(&picture(size, 0, pixels)))?
            .ok_or(MediaError::Damaged(source))?
    };
    times.iter().map(|at| draw(*at)).collect()
}

fn smaller(frame: Frame) -> Frame {
    let (width, height) = frame.canvas;
    let scale = (f64::from(WIDEST) / f64::from(width))
        .min(f64::from(TALLEST) / f64::from(height))
        .min(1.0);
    // Even, like every other size here.
    let shrink = |side: u32| ((f64::from(side) * scale / 2.0) as u32 * 2).max(2);
    Frame {
        canvas: (shrink(width), shrink(height)),
        picture: (shrink(frame.picture.0), shrink(frame.picture.1)),
        ..frame
    }
}

fn jpeg(picture: &frame::Video) -> Result<Vec<u8>, MediaError> {
    let (width, height) = (picture.width(), picture.height());
    let mut converted = frame::Video::empty();
    scaling::Context::get(
        Pixel::RGBA,
        width,
        height,
        Pixel::YUVJ420P,
        width,
        height,
        scaling::Flags::BILINEAR,
    )
    .while_(STEP)?
    .run(picture, &mut converted)
    .while_(STEP)?;
    converted.set_pts(Some(0));
    let codec = encoder::find(codec::Id::MJPEG)
        .ok_or(ffmpeg::Error::EncoderNotFound)
        .while_(STEP)?;
    let mut context = codec::Context::new_with_codec(codec);
    context.set_flags(codec::Flags::QSCALE);
    context.set_time_base(Rational(1, 25));
    let mut encoder = context.encoder().video().while_(STEP)?;
    encoder.set_width(width);
    encoder.set_height(height);
    encoder.set_format(Pixel::YUVJ420P);
    let quality = JPEG_QUALITY * ffi::FF_QP2LAMBDA;
    // SAFETY: the frame is ours and this is a plain number. The encoder reads it from each frame.
    unsafe { (*converted.as_mut_ptr()).quality = quality };
    let mut encoder = encoder.open_as(codec).while_(STEP)?;
    encoder.send_frame(&converted).while_(STEP)?;
    encoder.send_eof().while_(STEP)?;
    let mut packet = Packet::empty();
    encoder.receive_packet(&mut packet).while_(STEP)?;
    packet
        .data()
        .map(<[u8]>::to_vec)
        .ok_or(ffmpeg::Error::InvalidData)
        .while_(STEP)
}
