//! What a file is, without decoding it.

use crate::error::While;
use crate::video::seek_picture;
use crate::{MICROS, MISSING, MediaError, quiet};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use ffmpeg_next::format::context::Input;
use ffmpeg_next::{Rescale, codec, color, media};
use saycut_core::{Micros, Orientation, Source};
use std::path::{Path, PathBuf};

/// Files that only hold video. Playlists are left out because they can point at other files or the network.
const FORMATS: &str = "mov,matroska,avi,mpegts,mpeg,asf,flv,ogg,mxf,gif";

#[derive(Debug, Clone)]
pub struct Info {
    pub path: PathBuf,
    pub bytes: u64,
    pub duration: Micros,
    /// As shown, after the turn stored in the file.
    pub width: u32,
    pub height: u32,
    pub stored: Orientation,
    pub fps: f64,
    pub video_codec: &'static str,
    pub hdr: bool,
    pub audio: Option<AudioInfo>,
    pub(crate) video: usize,
    /// Frames differ in length by more than the odd rounding or dropped one.
    pub(crate) uneven: bool,
    pub(crate) codec: codec::Id,
    /// The size in the file, before its own turn and pixel shape.
    pub(crate) coded: (u32, u32),
    /// The first frame's time in the file. Everything outside this crate counts from it.
    pub(crate) start: Micros,
}

#[derive(Debug, Clone)]
pub struct AudioInfo {
    pub codec: &'static str,
    pub sample_rate: u32,
    pub channels: u32,
    pub(crate) stream: usize,
    pub(crate) id: codec::Id,
    /// Bits a second, or 0 when the file doesn't say.
    pub(crate) bits: i64,
}

impl Info {
    pub fn source(&self) -> Source {
        Source {
            duration: self.duration,
            width: self.width,
            height: self.height,
            audio: self.audio.is_some(),
        }
    }

    /// Where a cut costs nothing. Comes from the file's index when it has one, so it is quick for long videos.
    pub fn keyframes(&self) -> Result<Vec<Micros>, MediaError> {
        let mut input = open(&self.path)?;
        let is_mov = input.format().name().starts_with("mov");
        let shift = if is_mov {
            self.reorder_delay(&mut input)?
        } else {
            0
        };
        if entries(&input, self.video).is_empty() {
            // Matroska only reads its index when asked to seek.
            let _ = input.seek(self.start, ..);
        }
        let base = stream(&input, self.video)?.time_base();
        let time = |t: i64| t.rescale(base, MICROS) - self.start;
        let mut times: Vec<Micros> = entries(&input, self.video)
            .iter()
            .filter(|e| e.key)
            .map(|e| time(e.time + shift))
            .collect();
        // When frames are uneven and reordered, the delay differs from one to the next.
        // ponytail: reads the whole file then, which is rare. Parsing the MP4's own table would avoid it.
        if times.is_empty() || (self.uneven && shift != 0) {
            input = open(&self.path)?;
            times.clear();
            keep_only(&mut input, self.video);
            let mut packet = ffmpeg::Packet::empty();
            while packet.read(&mut input).is_ok() {
                if packet.stream() == self.video && packet.is_key() {
                    times.extend(packet.pts().map(time));
                }
            }
        }
        times.retain(|t| (0..self.duration).contains(t));
        times.sort_unstable();
        times.dedup();
        Ok(times)
    }

    /// MP4 indexes hold decoding times. Frames show this much later when the video has B-frames.
    fn reorder_delay(&self, input: &mut Input) -> Result<i64, MediaError> {
        let mut packet = ffmpeg::Packet::empty();
        while packet.read(input).is_ok() {
            if packet.stream() == self.video && packet.is_key() {
                return Ok(packet
                    .pts()
                    .zip(packet.dts())
                    .map_or(0, |(pts, dts)| pts - dts));
            }
        }
        Err(MediaError::Unreadable)
    }
}

pub fn probe(path: &Path) -> Result<Info, MediaError> {
    let bytes = match std::fs::metadata(path) {
        Ok(file) if file.is_file() => file.len(),
        _ => return Err(MediaError::NotFound),
    };
    let mut input = open(path)?;
    let video = input
        .streams()
        .best(media::Type::Video)
        .filter(|s| {
            !s.disposition()
                .contains(ffmpeg::format::stream::Disposition::ATTACHED_PIC)
        })
        .ok_or(MediaError::NoVideo)?;
    let parameters = video.parameters();
    // SAFETY: the stream owns these parameters and `input` outlives this borrow. Only plain numbers are read.
    let (width, height, aspect, transfer) = unsafe {
        let p = &*parameters.as_ptr();
        (
            p.width,
            p.height,
            ffmpeg::Rational::from(p.sample_aspect_ratio),
            color::TransferCharacteristic::from(p.color_trc),
        )
    };
    if width <= 0 || height <= 0 {
        return Err(MediaError::Unreadable);
    }
    if codec::decoder::find(parameters.id()).is_none() {
        return Err(MediaError::UnknownCodec);
    }
    let start = valid(video.start_time()).map_or(0, |t| t.rescale(video.time_base(), MICROS));
    let duration = valid(video.duration())
        .map(|d| d.rescale(video.time_base(), MICROS))
        .or_else(|| {
            let whole = valid(input.duration())?;
            // SAFETY: `input` is open, and `start_time` is a plain number.
            let first = valid(unsafe { (*input.as_ptr()).start_time }).unwrap_or(0);
            Some(whole - (start - first).max(0))
        })
        .unwrap_or(0);
    // Matroska only says how long the whole file is, sound included.
    let own_length = valid(video.duration()).is_some();
    let index = entries(&input, video.index());
    if index.iter().any(|e| e.end > bytes) {
        return Err(MediaError::Incomplete);
    }
    let stored = turn(&parameters);
    let pixel = if aspect.numerator() > 0 && aspect.denominator() > 0 {
        f64::from(aspect)
    } else {
        1.0
    };
    let coded = (width as u32, height as u32);
    let shown = (
        (f64::from(width) * pixel).round().max(1.0) as u32,
        height as u32,
    );
    if coded.0.max(coded.1).max(shown.0) > BIGGEST_SIDE {
        return Err(MediaError::UnknownCodec);
    }
    let (width, height) = if stored.quarter_turns % 2 == 1 {
        (shown.1, shown.0)
    } else {
        shown
    };
    let rate = [video.avg_frame_rate(), video.rate()]
        .into_iter()
        .find(|r| r.numerator() > 0 && r.denominator() > 0);
    let audio = input.streams().best(media::Type::Audio).and_then(|s| {
        let p = s.parameters();
        // SAFETY: the stream owns these parameters and `input` is still open. Only plain numbers are read.
        let (rate, channels, bits) = unsafe {
            (
                (*p.as_ptr()).sample_rate,
                (*p.as_ptr()).ch_layout.nb_channels,
                (*p.as_ptr()).bit_rate,
            )
        };
        let usable =
            rate >= LOWEST_RATE as i32 && channels > 0 && codec::decoder::find(p.id()).is_some();
        usable.then(|| AudioInfo {
            codec: p.id().name(),
            sample_rate: rate as u32,
            channels: channels as u32,
            stream: s.index(),
            id: p.id(),
            bits,
        })
    });
    let (average, usual) = (f64::from(video.avg_frame_rate()), f64::from(video.rate()));
    let uneven = (average / usual - 1.0).abs() > 0.01;
    let mut info = Info {
        path: path.to_path_buf(),
        bytes,
        duration,
        width,
        height,
        stored,
        fps: rate.map_or(30.0, f64::from),
        video_codec: parameters.id().name(),
        hdr: matches!(
            transfer,
            color::TransferCharacteristic::SMPTE2084 | color::TransferCharacteristic::ARIB_STD_B67
        ),
        audio,
        video: video.index(),
        uneven,
        codec: parameters.id(),
        coded,
        start,
    };
    if input.format().name().starts_with("mov") {
        // The index has already shown that all of an MP4 is there.
        if average != usual {
            let (picture, _) = ends(&mut input, &info)?;
            info.duration = info.duration.max(picture.unwrap_or(0));
        }
    } else {
        let (mut picture, any) = ends(&mut input, &info)?;
        if any < Some(duration - MISSING) {
            return Err(MediaError::Incomplete);
        }
        if picture.is_none() {
            // The sound goes on long after the picture, so the end of the picture has to be looked for.
            input = open(path)?;
            info.duration = 0;
            picture = ends(&mut input, &info)?.0;
        }
        if !own_length {
            info.duration = picture.unwrap_or(0);
        }
    }
    if !(1..=LONGEST).contains(&info.duration) {
        return Err(MediaError::Unreadable);
    }
    Ok(info)
}

/// Where the last frame really ends, and the last packet of any kind. Reads from the last keyframe on.
/// MP4 adds up decoding times, which comes out short when frames are both uneven and reordered.
fn ends(input: &mut Input, info: &Info) -> Result<(Option<Micros>, Option<Micros>), MediaError> {
    let mut next = if info.duration > 0 {
        seek_picture(input, info.video, info.start, info.duration)?
    } else {
        None
    };
    let bases: Vec<_> = input.streams().map(|s| s.time_base()).collect();
    let (mut picture, mut any) = (None, None);
    loop {
        let mut packet = next.take().unwrap_or_else(ffmpeg::Packet::empty);
        if packet.size() == 0 {
            match packet.read(input) {
                Ok(()) => {}
                Err(ffmpeg::Error::Eof) => return Ok((picture, any)),
                Err(_) => return Err(MediaError::Incomplete),
            }
        }
        let (Some(time), Some(base)) = (packet.pts().or(packet.dts()), bases.get(packet.stream()))
        else {
            continue;
        };
        let is_picture = packet.stream() == info.video;
        // Matroska often leaves out how long the last frame shows.
        let length = match packet.duration() {
            0 if is_picture => (1_000_000.0 / info.fps) as Micros,
            ticks => ticks.rescale(*base, MICROS),
        };
        let end = Some(time.rescale(*base, MICROS) - info.start + length);
        any = any.max(end);
        if is_picture {
            picture = picture.max(end);
        }
    }
}

/// Sound slower than this isn't sound, and would make converting it blow up.
pub(crate) const LOWEST_RATE: u32 = 4000;
/// The most a graphics card takes. No real video comes near.
const BIGGEST_SIDE: u32 = 16_384;
/// A hundred hours. A longer claim comes from a damaged file, and would fill the disk with silence.
const LONGEST: Micros = 360_000_000_000;

/// Opens a local file, and nothing the file might point to.
pub(crate) fn open(path: &Path) -> Result<Input, MediaError> {
    quiet();
    let mut options = ffmpeg::Dictionary::new();
    options.set("protocol_whitelist", "file");
    options.set("format_whitelist", FORMATS);
    // An MP4 can say its data is in another file. Never look there.
    options.set("enable_drefs", "0");
    ffmpeg::format::input_with_dictionary(&address(path)?, options)
        .map_err(|_| MediaError::Unreadable)
}

/// `file:` keeps FFmpeg from reading a name like `concat:a|b` as an instruction.
pub(crate) fn address(path: &Path) -> Result<String, MediaError> {
    let path = std::path::absolute(path).map_err(|_| MediaError::NotFound)?;
    path.to_str()
        .map(|p| format!("file:{p}"))
        .ok_or(MediaError::NotFound)
}

pub(crate) fn stream(input: &Input, index: usize) -> Result<ffmpeg::Stream<'_>, MediaError> {
    input
        .stream(index)
        .ok_or(ffmpeg::Error::StreamNotFound)
        .while_("reading the file")
}

/// Lets the reader skip the bytes of every other stream.
pub(crate) fn keep_only(input: &mut Input, index: usize) {
    for mut stream in input.streams_mut() {
        if stream.index() != index {
            // SAFETY: the stream belongs to `input`, which is borrowed mutably here. `discard` is a plain setting.
            unsafe { (*stream.as_mut_ptr()).discard = ffi::AVDiscard::AVDISCARD_ALL };
        }
    }
}

struct Entry {
    time: i64,
    end: u64,
    key: bool,
}

fn entries(input: &Input, index: usize) -> Vec<Entry> {
    let Some(stream) = input.stream(index) else {
        return Vec::new();
    };
    // SAFETY: `input` is open and not read from here, so FFmpeg's index stays put. Entries are copied out one
    // at a time, and null is checked. FFmpeg takes a mutable pointer but only reads.
    unsafe {
        let stream = stream.as_ptr().cast_mut();
        (0..ffi::avformat_index_get_entries_count(stream))
            .filter_map(|i| ffi::avformat_index_get_entry(stream, i).as_ref())
            .map(|e| Entry {
                time: e.timestamp,
                end: e.pos.max(0) as u64 + e.size().max(0) as u64,
                key: e.flags() & ffi::AVINDEX_KEYFRAME != 0,
            })
            .collect()
    }
}

/// The turn a phone stores beside the video. Newer FFmpeg keeps it with the codec parameters.
fn turn(parameters: &codec::Parameters) -> Orientation {
    // SAFETY: the parameters are borrowed for the whole block. The side data is checked for null and for
    // holding the nine numbers of a matrix, and is read without assuming alignment.
    let matrix = unsafe {
        let p = &*parameters.as_ptr();
        ffi::av_packet_side_data_get(
            p.coded_side_data,
            p.nb_coded_side_data,
            ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        )
        .as_ref()
        .filter(|s| s.size >= size_of::<[i32; 9]>())
        .map(|s| s.data.cast::<[i32; 9]>().read_unaligned())
    };
    matrix.map_or(Orientation::default(), |m| {
        orientation([m[0], m[1], m[3], m[4]].map(i64::from))
    })
}

/// `[a, b, c, d]` sends a point right by (a, b) and a point down by (c, d).
fn orientation([a, b, c, d]: [i64; 4]) -> Orientation {
    let mirrored = a * d - b * c < 0;
    let a = if mirrored { -a } else { a };
    let quarter_turns = match a.abs() >= b.abs() {
        true if a >= 0 => 0,
        true => 2,
        false if b > 0 => 1,
        false => 3,
    };
    Orientation {
        quarter_turns,
        mirrored,
    }
}

fn valid(time: i64) -> Option<i64> {
    (time != ffi::AV_NOPTS_VALUE).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_become_turns() {
        let one = 65536;
        for (matrix, quarter_turns, mirrored) in [
            ([one, 0, 0, one], 0, false),
            ([0, one, -one, 0], 1, false),
            ([-one, 0, 0, -one], 2, false),
            ([0, -one, one, 0], 3, false),
            ([-one, 0, 0, one], 0, true),
            ([one, 0, 0, -one], 2, true),
            ([0, 0, 0, 0], 0, false),
        ] {
            assert_eq!(
                orientation(matrix),
                Orientation {
                    quarter_turns,
                    mirrored
                },
                "{matrix:?}"
            );
        }
    }
}
