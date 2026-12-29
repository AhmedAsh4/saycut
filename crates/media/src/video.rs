//! Decoding frames, on the graphics card when it can and on the processor when it can't.

use crate::error::While;
use crate::probe::{Info, keep_only, open, stream};
use crate::{BLINK, MICROS, MediaError};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::format::context::Input;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{Packet, Rational, Rescale, codec, color, decoder, ffi, frame, threading};
use saycut_core::{Micros, Orientation};
use saycut_render::{Colour, Layout, Light, Matrix, Plane, Planes};
use std::ptr;

pub(crate) const AGAIN: ffmpeg::Error = ffmpeg::Error::Other {
    errno: ffmpeg::error::EAGAIN,
};
/// Decoded frames we may hold on the graphics card besides the ones the decoder needs.
const HELD_ON_CARD: i32 = 4;
/// Frames kept to be filled again. Playing needs a few at a time.
const SPARES: usize = 6;
/// Up to this far ahead, decoding on is quicker than starting again at a keyframe.
const NEAR: Micros = 250_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decode {
    /// D3D11VA, then the processor if the card can't.
    Hardware,
    Software,
    /// The processor, one frame at a time. Every other thread keeps frames of its own, which is wasted on `keyframe`.
    Slim,
}

pub struct VideoFrame {
    /// When it first shows, counted from the first frame.
    pub time: Micros,
    /// How long the file says it shows, or 0.
    pub(crate) length: Micros,
    frame: frame::Video,
}

pub struct VideoReader {
    info: Info,
    input: Input,
    decoder: decoder::Video,
    base: Rational,
    decode: Decode,
    queued: Option<Packet>,
    sought: Micros,
    last: Option<Micros>,
    /// The next frame, already decoded while finding out how long the one before it shows.
    ahead: Option<VideoFrame>,
    scaler: Option<scaling::Context>,
    spares: Spares,
    /// Frames before this that no other frame is built from don't need decoding.
    wanted: Micros,
    /// The latest frame left out that way.
    left_out: Micros,
}

impl VideoReader {
    pub fn open(info: &Info, decode: Decode) -> Result<Self, MediaError> {
        let mut input = open(&info.path)?;
        keep_only(&mut input, info.video);
        let (decoder, decode, base) = {
            let stream = stream(&input, info.video)?;
            let hardware = (decode == Decode::Hardware)
                .then(|| decoder(&stream, decode))
                .and_then(Result::ok);
            match hardware {
                Some(decoder) => (decoder, Decode::Hardware, stream.time_base()),
                None => (
                    decoder_or_unknown(&stream, decode)?,
                    if decode == Decode::Slim {
                        Decode::Slim
                    } else {
                        Decode::Software
                    },
                    stream.time_base(),
                ),
            }
        };
        Ok(Self {
            info: info.clone(),
            input,
            decoder,
            base,
            decode,
            queued: None,
            sought: 0,
            last: None,
            ahead: None,
            scaler: None,
            spares: Spares::default(),
            wanted: Micros::MIN,
            left_out: Micros::MIN,
        })
    }

    /// Which decoder is really in use. It is known for certain after the first frame.
    pub fn decode(&self) -> Decode {
        self.decode
    }

    /// The next `next` is at or before `time`, so frames up to it can be decoded.
    pub fn seek(&mut self, time: Micros) -> Result<(), MediaError> {
        self.ahead = None;
        self.last = None;
        self.sought = time;
        (self.wanted, self.left_out) = (Micros::MIN, Micros::MIN);
        self.queued = seek_picture(&mut self.input, self.info.video, self.info.start, time)?;
        self.decoder.flush();
        Ok(())
    }

    /// The frame on screen at `time`.
    pub fn at(&mut self, time: Micros) -> Result<Option<VideoFrame>, MediaError> {
        let shown = self.jump(time)?;
        shown.map(|f| self.download(f)).transpose()
    }

    /// The same, but it may still be on the graphics card. `next` gives the ones after it.
    pub(crate) fn jump(&mut self, time: Micros) -> Result<Option<VideoFrame>, MediaError> {
        let near = |next: &VideoFrame| (next.time - BLINK..next.time + NEAR).contains(&time);
        if self.ahead.as_ref().is_some_and(near) {
            (self.wanted, self.left_out) = (Micros::MIN, Micros::MIN);
            return self.last_by(time);
        }
        self.seek(time)?;
        self.wanted = time - (1_500_000.0 / self.info.fps) as Micros;
        let shown = self.last_by(time)?;
        // A long frame can be the one on screen even though it starts well before.
        if self.left_out > shown.as_ref().map_or(Micros::MIN, |frame| frame.time) {
            self.seek(time)?;
            return self.last_by(time);
        }
        Ok(shown)
    }

    fn last_by(&mut self, time: Micros) -> Result<Option<VideoFrame>, MediaError> {
        let mut shown = self.next()?;
        while let Some(next) = self.next()? {
            if next.time > time + BLINK {
                self.ahead = Some(next);
                break;
            }
            shown = Some(next);
        }
        Ok(shown)
    }

    /// The keyframe at or before `time`, from as little of the file as possible. For small pictures: `at` finds the
    /// exact frame.
    pub fn keyframe(&mut self, time: Micros) -> Result<Option<VideoFrame>, MediaError> {
        self.seek(time)?;
        if let Some(packet) = self.queued.take() {
            // Ending the stream here makes the decoder hand over its picture, instead of first asking for enough of
            // the frames after it to be sure of their order.
            let mut frame = frame::Video::empty();
            let sent = self.decoder.send_packet(&packet);
            let sent = sent.and_then(|()| self.decoder.send_eof());
            if sent
                .and_then(|()| self.decoder.receive_frame(&mut frame))
                .is_ok()
            {
                let time = frame.timestamp().map_or(time, |t| self.micros(t));
                let length = 0;
                let frame = VideoFrame {
                    time,
                    length,
                    frame,
                };
                return self.download(frame).map(Some);
            }
            self.seek(time)?;
        }
        self.next()?.map(|frame| self.download(frame)).transpose()
    }

    /// The next frame in order. It may still be on the graphics card: see `download`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        if let Some(frame) = self.ahead.take() {
            return Ok(Some(frame));
        }
        loop {
            let mut frame = frame::Video::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) if self.decode == Decode::Hardware && frame.format() != Pixel::D3D11 => {
                    self.fall_back()?
                }
                Ok(()) => {
                    let step = (1_000_000.0 / self.info.fps) as Micros;
                    let time = frame
                        .timestamp()
                        .map_or(self.last.map_or(0, |t| t + step), |t| self.micros(t));
                    // Frames repeat after a fall back.
                    if self.last.is_none_or(|last| time > last) {
                        self.last = Some(time);
                        // SAFETY: the frame is live and this is a plain number.
                        let length =
                            unsafe { (*frame.as_ptr()).duration }.rescale(self.base, MICROS);
                        return Ok(Some(VideoFrame {
                            time,
                            length,
                            frame,
                        }));
                    }
                }
                Err(ffmpeg::Error::Eof) => return Ok(None),
                Err(AGAIN) => match self.packet()? {
                    Some(packet) => match self.send(&packet) {
                        // One bad packet costs a frame or two, not the video.
                        Ok(()) | Err(ffmpeg::Error::InvalidData) => {}
                        Err(_) if self.decode == Decode::Hardware => self.fall_back()?,
                        Err(_) => return Err(self.damaged()),
                    },
                    None => self.decoder.send_eof().while_("decoding")?,
                },
                Err(ffmpeg::Error::InvalidData) => {}
                Err(_) if self.decode == Decode::Hardware => self.fall_back()?,
                Err(_) => return Err(self.damaged()),
            }
        }
    }

    /// Brings a frame into ordinary memory, in a layout the renderer reads.
    pub fn download(&mut self, shown: VideoFrame) -> Result<VideoFrame, MediaError> {
        let VideoFrame {
            time,
            length,
            mut frame,
        } = shown;
        // SAFETY: the frame is live and these are plain numbers.
        if unsafe { (*frame.as_ptr()).linesize }
            .iter()
            .any(|stride| *stride < 0)
        {
            // Stored bottom row first, which safe slices can't describe.
            return Err(MediaError::UnknownCodec);
        }
        if frame.format() == Pixel::D3D11 {
            let mut copy = self.spares.like(&frame);
            // SAFETY: both frames are live. `copy` has room for `frame`, or is empty, and then FFmpeg allocates it
            // to fit. The second call copies times and colour tags.
            let code = unsafe {
                match ffi::av_hwframe_transfer_data(copy.as_mut_ptr(), frame.as_ptr(), 0) {
                    0 => ffi::av_frame_copy_props(copy.as_mut_ptr(), frame.as_ptr()),
                    error => error,
                }
            };
            if code < 0 {
                return Err(ffmpeg::Error::from(code))
                    .while_("copying a frame from the graphics card");
            }
            frame = copy;
        }
        if layout(frame.format()).is_none() {
            frame = self.convert(&frame)?;
        }
        Ok(VideoFrame {
            time,
            length,
            frame,
        })
    }

    /// Only for rare layouts, such as 4:2:2 from cameras and RGB from screen recorders.
    fn convert(&mut self, frame: &frame::Video) -> Result<frame::Video, MediaError> {
        let (width, height) = (frame.width(), frame.height());
        // SAFETY: the descriptor table is static, and the pointer is checked for null.
        let (deep, rgb) = unsafe {
            ffi::av_pix_fmt_desc_get(frame.format().into())
                .as_ref()
                .map_or((false, false), |d| {
                    (
                        d.comp[0].depth > 8,
                        d.flags & ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0,
                    )
                })
        };
        let full = matches!(
            frame.format(),
            Pixel::YUVJ422P | Pixel::YUVJ444P | Pixel::YUVJ440P
        );
        let to = match (deep, full) {
            (true, _) => Pixel::YUV420P10LE,
            (_, true) => Pixel::YUVJ420P,
            _ => Pixel::YUV420P,
        };
        let same = |s: &scaling::Context| {
            let from = s.input();
            (from.format, from.width, from.height) == (frame.format(), width, height)
        };
        if !self.scaler.as_ref().is_some_and(same) {
            let flags = scaling::Flags::BILINEAR | scaling::Flags::ACCURATE_RND;
            let scaler =
                scaling::Context::get(frame.format(), width, height, to, width, height, flags);
            self.scaler = Some(scaler.map_err(|_| MediaError::UnknownCodec)?);
        }
        let mut out = frame::Video::empty();
        if let Some(scaler) = &mut self.scaler {
            scaler.run(frame, &mut out).while_("converting a frame")?;
        }
        // SAFETY: both frames are live, and this only copies times and colour tags.
        unsafe { ffi::av_frame_copy_props(out.as_mut_ptr(), frame.as_ptr()) };
        if rgb {
            out.set_color_space(color::Space::SMPTE170M);
            out.set_color_range(color::Range::MPEG);
        }
        Ok(out)
    }

    fn send(&mut self, packet: &Packet) -> Result<(), ffmpeg::Error> {
        let time = packet.pts().map(|t| self.micros(t));
        let early = time.filter(|time| *time < self.wanted);
        self.decoder.skip_frame(match early {
            Some(_) => ffmpeg::Discard::NonReference,
            None => ffmpeg::Discard::Default,
        });
        if let Some(time) = early {
            self.left_out = self.left_out.max(time);
        }
        self.decoder.send_packet(packet)
    }

    fn packet(&mut self) -> Result<Option<Packet>, MediaError> {
        if let Some(packet) = self.queued.take() {
            return Ok(Some(packet));
        }
        next_packet(&mut self.input, self.info.video).map_err(|_| self.damaged())
    }

    fn fall_back(&mut self) -> Result<(), MediaError> {
        self.decoder =
            decoder_or_unknown(&stream(&self.input, self.info.video)?, Decode::Software)?;
        self.decode = Decode::Software;
        let (sought, last) = (self.sought, self.last);
        self.seek(last.unwrap_or(sought))?;
        self.last = last;
        Ok(())
    }

    fn damaged(&self) -> MediaError {
        MediaError::Damaged(self.last.unwrap_or(self.sought))
    }

    fn micros(&self, time: i64) -> Micros {
        time.rescale(self.base, MICROS) - self.info.start
    }
}

/// Moves to a keyframe that shows at or before `time`, or to the first one, and returns its packet.
pub(crate) fn seek_picture(
    input: &mut Input,
    index: usize,
    start: Micros,
    time: Micros,
) -> Result<Option<Packet>, MediaError> {
    const STEP: &str = "moving to another part of the video";
    let base = stream(input, index)?.time_base();
    let (mut target, mut back) = (time, 1_000_000);
    loop {
        let at = start + target.max(0);
        input
            .seek(at, ..at)
            .or_else(|_| input.seek(at, ..))
            .while_(STEP)?;
        let mut packet = next_packet(input, index).while_(STEP)?;
        // Some formats land between keyframes, where nothing decodes.
        while target > 0 && packet.as_ref().is_some_and(|p| !p.is_key()) {
            packet = next_packet(input, index).while_(STEP)?;
        }
        // A keyframe is stored earlier than it shows, so the one found may still be too late.
        let shows = packet
            .as_ref()
            // AVI only keeps decoding times.
            .and_then(|p| p.pts().or(p.dts()))
            .map(|t| t.rescale(base, MICROS) - start);
        if shows.is_some_and(|t| t <= time) {
            return Ok(packet);
        }
        if target <= 0 {
            // Broadcast streams can only be searched roughly, which may skip their first keyframe.
            return if to_first_byte(input) {
                next_packet(input, index).while_(STEP)
            } else {
                Ok(packet)
            };
        }
        target -= back;
        back *= 2;
    }
}

/// Goes back to the very start of a broadcast stream. False, with nothing changed, for any other format:
/// those have an index, and some can't be read from any byte.
pub(crate) fn to_first_byte(input: &mut Input) -> bool {
    if !input.format().name().starts_with("mpeg") {
        return false;
    }
    // SAFETY: the input is open, and this only moves its reading position.
    unsafe { ffi::av_seek_frame(input.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BYTE) >= 0 }
}

/// Bad reads in a row before a file is given up on, so a damaged one can't keep us here for ever.
const MOST_BAD_READS: u32 = 1000;

/// The next packet of one stream, or `None` at the end.
pub(crate) fn next_packet(
    input: &mut Input,
    stream: usize,
) -> Result<Option<Packet>, ffmpeg::Error> {
    let mut packet = Packet::empty();
    let mut bad = 0;
    loop {
        match packet.read(input) {
            Ok(()) if packet.stream() == stream => return Ok(Some(packet)),
            Ok(()) => bad = 0,
            Err(ffmpeg::Error::InvalidData) if bad < MOST_BAD_READS => bad += 1,
            Err(ffmpeg::Error::Eof) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
}

/// Room for frames, used again once whoever had it is done. Windows hands out memory this big slowly:
/// filling a new 4K frame took 5.8 ms, and a used one 0.5.
#[derive(Default)]
struct Spares(Vec<frame::Video>);

impl Spares {
    /// Room for a frame that is on the graphics card. Empty when its layout isn't one we read.
    fn like(&mut self, card: &frame::Video) -> frame::Video {
        // SAFETY: the frame is live, and a frame on the card always says which pool it is from.
        let format = unsafe {
            (*card.as_ptr()).hw_frames_ctx.as_ref().map(|pool| {
                let pool = pool.data.cast::<ffi::AVHWFramesContext>();
                Pixel::from((*pool).sw_format)
            })
        };
        match format.filter(|format| layout(*format).is_some()) {
            Some(format) => self.room(format, card.width(), card.height()),
            None => frame::Video::empty(),
        }
    }

    fn room(&mut self, format: Pixel, width: u32, height: u32) -> frame::Video {
        self.0
            .retain(|f| (f.format(), f.width(), f.height()) == (format, width, height));
        // SAFETY: the frame is live. This only asks whether anyone else still holds its memory.
        let free = |f: &mut frame::Video| unsafe { ffi::av_frame_is_writable(f.as_mut_ptr()) > 0 };
        let spare = match self.0.iter_mut().position(free) {
            Some(i) => &self.0[i],
            None => {
                let new = frame::Video::new(format, width, height);
                if self.0.len() == SPARES {
                    return new;
                }
                self.0.push(new);
                &self.0[self.0.len() - 1]
            }
        };
        let mut shared = frame::Video::empty();
        // SAFETY: both frames are live and `shared` is empty. They count who holds the memory, so it is freed after
        // the last one. If this fails `shared` stays empty, and FFmpeg allocates it later.
        unsafe { ffi::av_frame_ref(shared.as_mut_ptr(), spare.as_ptr()) };
        shared
    }
}

fn decoder_or_unknown(
    stream: &ffmpeg::Stream<'_>,
    decode: Decode,
) -> Result<decoder::Video, MediaError> {
    let decode = match decode {
        Decode::Slim => Decode::Slim,
        _ => Decode::Software,
    };
    decoder(stream, decode).map_err(|_| MediaError::UnknownCodec)
}

pub(crate) fn decoder(
    stream: &ffmpeg::Stream<'_>,
    decode: Decode,
) -> Result<decoder::Video, ffmpeg::Error> {
    let mut context = codec::Context::from_parameters(stream.parameters())?;
    match decode {
        Decode::Software => context.set_threading(threading::Config::kind(threading::Type::Frame)),
        Decode::Slim => context.set_threading(threading::Config::count(1)),
        Decode::Hardware => {
            // SAFETY: `context` isn't open yet, which is when FFmpeg wants these set. It takes over the
            // device reference made here and frees it with itself. On failure nothing was allocated.
            // FFmpeg's own format choice then prefers the device, and skips it if the card can't.
            unsafe {
                let mut device = ptr::null_mut();
                let kind = ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA;
                let code =
                    ffi::av_hwdevice_ctx_create(&mut device, kind, ptr::null(), ptr::null_mut(), 0);
                if code < 0 {
                    return Err(code.into());
                }
                let context = context.as_mut_ptr();
                (*context).hw_device_ctx = device;
                (*context).extra_hw_frames = HELD_ON_CARD;
                (*context).thread_count = 1;
            }
        }
    }
    let mut decoder = context.decoder();
    decoder.set_packet_time_base(stream.time_base());
    decoder.video()
}

fn layout(format: Pixel) -> Option<Layout> {
    match format {
        Pixel::NV12 => Some(Layout::Nv12),
        Pixel::P010LE => Some(Layout::P010),
        Pixel::YUV420P | Pixel::YUVJ420P => Some(Layout::I420),
        Pixel::YUV420P10LE => Some(Layout::I420P10),
        _ => None,
    }
}

impl VideoFrame {
    /// Only after `download`; before it there is nothing in memory to point at.
    pub fn planes(&self, stored: Orientation) -> Option<Planes<'_>> {
        let frame = &self.frame;
        let layout = layout(frame.format())?;
        let plane = |i: usize| {
            (i < frame.planes()).then(|| Plane {
                data: frame.data(i),
                stride: frame.stride(i) as u32,
            })
        };
        Some(Planes {
            width: frame.width(),
            height: frame.height(),
            layout,
            colour: self.colour(),
            stored,
            planes: [plane(0), plane(1), plane(2)],
        })
    }

    pub(crate) fn colour(&self) -> Colour {
        let frame = &self.frame;
        // Untagged video follows the old rule: standard definition is BT.601, anything bigger BT.709.
        let small =
            frame.width().max(frame.height()) < 1280 && frame.width().min(frame.height()) <= 576;
        Colour {
            matrix: match frame.color_space() {
                color::Space::BT709 => Matrix::Bt709,
                color::Space::BT2020NCL | color::Space::BT2020CL => Matrix::Bt2020,
                color::Space::Unspecified if !small => Matrix::Bt709,
                _ => Matrix::Bt601,
            },
            full_range: frame.color_range() == color::Range::JPEG
                || frame.format() == Pixel::YUVJ420P,
            light: match frame.color_transfer_characteristic() {
                color::TransferCharacteristic::SMPTE2084 => Light::Pq,
                color::TransferCharacteristic::ARIB_STD_B67 => Light::Hlg,
                _ => Light::Sdr,
            },
            wide: frame.color_primaries() == color::Primaries::BT2020,
            chroma_centred: frame.chroma_location() == ffmpeg::chroma::Location::Center,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        (0..self.frame.planes())
            .map(|i| self.frame.data(i).len())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_used_again_only_when_nobody_has_it() {
        let mut spares = Spares::default();
        let mut room = || spares.room(Pixel::NV12, 640, 360);
        let first = room();
        let place = first.data(0).as_ptr();
        let second = room();
        assert_ne!(second.data(0).as_ptr(), place);
        drop(first);
        assert_eq!(room().data(0).as_ptr(), place);
        let many: Vec<_> = (0..SPARES * 2).map(|_| room()).collect();
        let places: std::collections::HashSet<_> =
            many.iter().map(|f| f.data(0).as_ptr()).collect();
        assert_eq!(places.len(), many.len());
        drop((many, second));
        assert_eq!(spares.0.len(), SPARES);
        spares.room(Pixel::NV12, 320, 180);
        assert_eq!(spares.0.len(), 1);
    }

    /// Prints what using memory again saves for a 4K frame. `--ignored --nocapture` shows it.
    #[test]
    #[ignore = "only measures"]
    fn time_for_memory() {
        let from = frame::Video::new(Pixel::NV12, 3840, 2160);
        let mut spares = Spares::default();
        for again in [false, true, false, true] {
            let started = std::time::Instant::now();
            for _ in 0..200 {
                let mut to = if again {
                    spares.room(Pixel::NV12, 3840, 2160)
                } else {
                    frame::Video::new(Pixel::NV12, 3840, 2160)
                };
                for i in 0..2 {
                    to.data_mut(i).copy_from_slice(from.data(i));
                }
            }
            println!(
                "again {again}: {:.2} ms a frame",
                started.elapsed().as_secs_f64() * 5.0
            );
        }
    }
}
