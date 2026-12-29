//! Keeping the original packets. Finds where a cut needs no encoding, and how little it needs elsewhere.

use crate::encode::{Quality, VideoEncoder};
use crate::error::While;
use crate::mux::Muxer;
use crate::probe::{Info, keep_only, open, stream};
use crate::video::{AGAIN, Decode, decoder, next_packet, seek_picture};
use crate::{BLINK, MICROS, MISSING, MediaError};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::context::Input;
use ffmpeg_next::{Packet, Rational, Rescale, codec, ffi, frame, media};
use saycut_core::{Micros, Span};
use std::path::Path;

/// Packets read after a keyframe to see whether earlier frames follow it.
const REORDERED: usize = 8;
/// How much is played on each side of a join to check it.
const AROUND_JOIN: Micros = 300_000;
/// Keyframes further apart than this aren't worth looking for.
const LONGEST_GOP: Micros = 30_000_000;

/// Tells the exporter to encode everything instead.
pub(crate) const CANT_JOIN: MediaError =
    MediaError::Internal("joining the pieces", ffmpeg::Error::InvalidData);

/// What happens to one stretch of a kept segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Piece {
    /// `key` is the keyframe on screen when the span starts.
    Copy {
        key: Micros,
        span: Span,
    },
    Encode(Span),
}

/// Codecs that play from an MP4 everywhere.
pub(crate) fn fits_mp4(codec: codec::Id) -> bool {
    matches!(codec, codec::Id::H264 | codec::Id::HEVC | codec::Id::AV1)
}

/// A packet's place: when it shows, and whether decoding can start there.
#[derive(Clone, Copy)]
struct Seen {
    time: Micros,
    key: bool,
}

pub(crate) struct Cutter {
    input: Input,
    video: usize,
    start: Micros,
    base: Rational,
    duration: Micros,
    codec: codec::Id,
    /// Bytes in front of each part of a packet that say how long it is. 0 when start codes divide them.
    length_bytes: usize,
}

impl Cutter {
    pub fn open(info: &Info) -> Result<Self, MediaError> {
        let mut input = open(&info.path)?;
        keep_only(&mut input, info.video);
        let (base, parameters) = {
            let video = stream(&input, info.video)?;
            (video.time_base(), video.parameters())
        };
        Ok(Self {
            codec: info.codec,
            length_bytes: length_bytes(info.codec, extradata(&parameters)),

            input,
            video: info.video,
            start: info.start,
            base,
            duration: info.duration,
        })
    }

    /// Splits a segment into what can be copied and what can't.
    pub fn pieces(&mut self, span: Span) -> Result<Vec<Piece>, MediaError> {
        let whole = vec![Piece::Encode(span)];
        let around = self.around(span.from)?;
        let mut pieces = Vec::new();
        let (key, from) = match on_screen(&around, span.from).filter(|t| is_cut_point(&around, *t))
        {
            Some(key) => (key, span.from),
            None => {
                let later = around
                    .iter()
                    .map(|p| p.time)
                    .find(|t| *t > span.from && is_cut_point(&around, *t));
                let Some(key) = later.filter(|t| *t < span.to - BLINK) else {
                    return Ok(whole);
                };
                pieces.push(Piece::Encode(Span {
                    from: span.from,
                    to: key,
                }));
                (key, key)
            }
        };
        let rest = Piece::Copy {
            key,
            span: Span { from, to: span.to },
        };
        if span.to >= self.duration - BLINK {
            pieces.push(rest);
            return Ok(pieces);
        }
        let around = self.around(span.to)?;
        if ends_cleanly(&around, span.to) {
            pieces.push(rest);
            return Ok(pieces);
        }
        match around
            .first()
            .map(|p| p.time)
            .filter(|last| *last > key && is_cut_point(&around, *last))
        {
            Some(last) => {
                pieces.push(Piece::Copy {
                    key,
                    span: Span { from, to: last },
                });
                pieces.push(Piece::Encode(Span {
                    from: last,
                    to: span.to,
                }));
                Ok(pieces)
            }
            None => Ok(whole),
        }
    }

    /// Packets in file order, from the keyframe before `time` until just after the next one.
    fn around(&mut self, time: Micros) -> Result<Vec<Seen>, MediaError> {
        let mut packet = seek_picture(&mut self.input, self.video, self.start, time)?;
        let mut seen: Vec<Seen> = Vec::new();
        let mut enough = usize::MAX;
        while let Some(found) = packet {
            if let Some(at) = self.time(&found) {
                seen.push(Seen {
                    time: at,
                    key: found.is_key() && self.starts_fresh(&found),
                });
                if found.is_key() && at >= time - BLINK && enough == usize::MAX {
                    enough = seen.len() + REORDERED;
                }
                if seen.len() >= enough || at > time + LONGEST_GOP {
                    break;
                }
            }
            packet = next_packet(&mut self.input, self.video).while_("reading the video")?;
        }
        Ok(seen)
    }

    /// Whether decoding really starts over here. Some keyframes only start over halfway: they carry on the
    /// numbering of frames that were cut, so after a join they would show in the wrong order.
    fn starts_fresh(&self, packet: &Packet) -> bool {
        let data = packet.data().unwrap_or(&[]);
        let fresh = |unit: &[u8]| match self.codec {
            codec::Id::H264 => unit[0] & 31 == 5,
            // IDR and BLA pictures.
            _ => (16..=20).contains(&(unit[0] >> 1 & 63)),
        };
        match (self.codec, self.length_bytes) {
            (codec::Id::H264 | codec::Id::HEVC, 0) => units(data).any(fresh),
            (codec::Id::H264 | codec::Id::HEVC, size) => measured_units(data, size).any(fresh),
            _ => true,
        }
    }

    fn time(&self, packet: &Packet) -> Option<Micros> {
        packet
            .pts()
            .map(|t| t.rescale(self.base, MICROS) - self.start)
    }

    /// Copies packets from `key` on, so that `span` starts at `at`. A frame already on screen when the span
    /// starts shows for only the rest of its time.
    pub fn copy(
        &mut self,
        key: Micros,
        span: Span,
        at: Micros,
        muxer: &mut Muxer,
        step: &mut dyn FnMut(Micros) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let ticks = |t: Micros| t.rescale(MICROS, self.base);
        let shift = ticks(at) - ticks(self.start + span.from);
        let mut packet = seek_picture(&mut self.input, self.video, self.start, key + BLINK)?;
        let (mut started, mut reached) = (false, 0);
        while let Some(mut found) = packet {
            let time = self.time(&found).ok_or(CANT_JOIN)?;
            started |= found.is_key() && (time - key).abs() < BLINK;
            if started {
                if time >= span.to - BLINK {
                    reached = span.to;
                    break;
                }
                step(at + (time - span.from).max(0))?;
                reached = reached.max(time + found.duration().rescale(self.base, MICROS));
                found.set_pts(found.pts().map(|t| (t + shift).max(ticks(at))));
                found.set_dts(found.dts().map(|t| t + shift));
                found.set_duration(
                    found
                        .duration()
                        .min(ticks(span.to - time.max(span.from)))
                        .max(0),
                );
                muxer.video(found)?;
            }
            packet = next_packet(&mut self.input, self.video).while_("copying the video")?;
        }
        match started {
            false => Err(CANT_JOIN),
            true if reached < span.to - MISSING => Err(MediaError::Damaged(reached)),
            true => Ok(()),
        }
    }

    pub fn parameters(&self) -> Result<(codec::Parameters, Rational), MediaError> {
        Ok((stream(&self.input, self.video)?.parameters(), self.base))
    }
}

/// Plays a little of a finished file around each join, and fails unless every frame comes out, in order and
/// without complaints.
pub(crate) fn check_joins(path: &Path, joins: &[Micros]) -> Result<(), MediaError> {
    joins.iter().try_for_each(|join| {
        let played = plays(path, *join).unwrap_or(false);
        if played { Ok(()) } else { Err(CANT_JOIN) }
    })
}

fn plays(path: &Path, join: Micros) -> Result<bool, MediaError> {
    const STEP: &str = "checking the joins";
    let mut input = open(path)?;
    let (index, start, base, mut decoder) = {
        let video = input.streams().best(media::Type::Video).ok_or(CANT_JOIN)?;
        let base = video.time_base();
        let start = video.start_time().rescale(base, MICROS);
        (
            video.index(),
            start,
            base,
            decoder(&video, Decode::Software).while_(STEP)?,
        )
    };
    // SAFETY: the decoder is ours and this is a plain setting: report damage instead of hiding it.
    unsafe { (*decoder.as_mut_ptr()).err_recognition |= ffi::AV_EF_EXPLODE };
    keep_only(&mut input, index);
    let mut packet = seek_picture(&mut input, index, start, (join - AROUND_JOIN).max(0))?;
    let (mut sent, mut shown, mut last) = (0, 0, i64::MIN);
    loop {
        let past = |p: &Packet| {
            p.pts()
                .is_some_and(|t| t.rescale(base, MICROS) - start > join + AROUND_JOIN)
        };
        match packet.take().filter(|p| !past(p)) {
            Some(found) => {
                decoder.send_packet(&found).while_(STEP)?;
                sent += 1;
                packet = next_packet(&mut input, index).while_(STEP)?;
            }
            None => decoder.send_eof().while_(STEP)?,
        }
        loop {
            let mut frame = frame::Video::empty();
            match decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    let time = frame.timestamp().unwrap_or(i64::MIN);
                    // SAFETY: the frame is live and this is a plain number.
                    let broken = unsafe { (*frame.as_ptr()).decode_error_flags } != 0;
                    if broken || time <= last {
                        return Ok(false);
                    }
                    (last, shown) = (time, shown + 1);
                }
                Err(AGAIN) => break,
                Err(ffmpeg::Error::Eof) => return Ok(sent == shown),
                Err(error) => return Err(error).while_(STEP),
            }
        }
    }
}

/// The frame showing at a moment.
fn on_screen(seen: &[Seen], time: Micros) -> Option<Micros> {
    let mut times: Vec<Micros> = seen.iter().map(|p| p.time).collect();
    times.sort_unstable();
    let next = times
        .iter()
        .position(|t| *t > time + BLINK)
        .unwrap_or(times.len());
    times.get(next.saturating_sub(1)).copied()
}

/// Whether the frame at `time` is a keyframe that nothing shown before it needs.
fn is_cut_point(seen: &[Seen], time: Micros) -> bool {
    seen.iter()
        .position(|p| p.key && p.time == time)
        .is_some_and(|i| seen[i + 1..].iter().all(|later| later.time > time))
}

/// Whether stopping at a moment leaves out only packets at the end, so the rest still decodes.
fn ends_cleanly(seen: &[Seen], time: Micros) -> bool {
    let kept = |p: &Seen| p.time < time - BLINK;
    seen.iter().skip_while(|p| kept(p)).all(|p| !kept(p))
}

/// An encoder whose output can sit in the same stream as the original's, or `None`.
pub(crate) fn matching_encoder(info: &Info) -> Result<Option<VideoEncoder>, MediaError> {
    let size = info.coded;
    if info.codec != codec::Id::H264 || size.0 % 2 == 1 || size.1 % 2 == 1 {
        return Ok(None);
    }
    let input = open(&info.path)?;
    let theirs = stream(&input, info.video)?.parameters();
    // SAFETY: the parameters are live and this is a plain number.
    let reorders = unsafe { (*theirs.as_ptr()).video_delay } > 0;
    // Ours never does, so the headers would differ. Starting an encoder to find that out takes 200 ms.
    if reorders {
        return Ok(None);
    }
    // Only a file that came from this encoder through FFmpeg can match, like one Saycut saved. Phones' never do.
    let maker = input.metadata().get("encoder").map(str::to_owned);
    if !maker.is_some_and(|maker| maker.starts_with("Lavf")) {
        return Ok(None);
    }
    let encoder = VideoEncoder::open(size, info.fps, Quality::Good)?;
    let ours = headers(extradata(&encoder.parameters()));
    let same = ours.is_some()
        && ours == headers(extradata(&theirs))
        && extradata(&theirs).first() == Some(&1);
    Ok(same.then_some(encoder))
}

fn extradata(parameters: &codec::Parameters) -> &[u8] {
    // SAFETY: the pointer and length come from the same live parameters, and the slice borrows them.
    unsafe {
        let p = &*parameters.as_ptr();
        if p.extradata.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(p.extradata, p.extradata_size.max(0) as usize)
        }
    }
}

const SPS: u8 = 7;
const PPS: u8 = 8;
const DELIMITER: u8 = 9;

/// The decoder settings of an H.264 stream, from either way of storing them.
fn headers(data: &[u8]) -> Option<Vec<Vec<u8>>> {
    if data.first() != Some(&1) {
        let found: Vec<Vec<u8>> = units(data)
            .filter(|u| matches!(u[0] & 31, SPS | PPS))
            .map(<[u8]>::to_vec)
            .collect();
        return (!found.is_empty()).then_some(found);
    }
    // MP4 style: five bytes, a count of SPS, then each with its length, then the same for PPS.
    if data.get(4)? & 3 != 3 {
        return None;
    }
    let mut found = Vec::new();
    let mut at = 5;
    for mask in [31, 255] {
        let count = data.get(at)? & mask;
        at += 1;
        for _ in 0..count {
            let length = usize::from(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]));
            found.push(data.get(at + 2..at + 2 + length)?.to_vec());
            at += 2 + length;
        }
    }
    Some(found)
}

fn length_bytes(codec: codec::Id, extradata: &[u8]) -> usize {
    let place = if codec == codec::Id::HEVC { 21 } else { 4 };
    match (extradata.first(), extradata.get(place)) {
        (Some(1), Some(sizes)) => usize::from(sizes & 3) + 1,
        _ => 0,
    }
}

/// The parts of a packet that each start with their length, never empty. Stops at the first bad length.
fn measured_units(mut data: &[u8], size: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let (length, rest) = data.split_at_checked(size)?;
        let length = length
            .iter()
            .fold(0, |sum, byte| sum << 8 | usize::from(*byte));
        let (unit, rest) = rest
            .split_at_checked(length)
            .filter(|(unit, _)| !unit.is_empty())?;
        data = rest;
        Some(unit)
    })
}

/// The parts between start codes, never empty.
fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let starts: Vec<usize> = (0..data.len().saturating_sub(2))
        .filter(|&i| data[i..i + 3] == [0, 0, 1])
        .collect();
    let ends: Vec<usize> = starts.iter().skip(1).copied().chain([data.len()]).collect();
    starts.into_iter().zip(ends).filter_map(|(start, end)| {
        let unit = &data[start + 3..end];
        let zeros = unit.iter().rev().take_while(|b| **b == 0).count();
        Some(&unit[..unit.len() - zeros]).filter(|u| !u.is_empty())
    })
}

/// Rewrites an encoder's packet the way the rest of an MP4 stores its pictures.
pub(crate) fn for_mp4(packet: &Packet) -> Packet {
    let mut data = Vec::with_capacity(packet.size() + 16);
    for unit in
        units(packet.data().unwrap_or(&[])).filter(|u| !matches!(u[0] & 31, SPS | PPS | DELIMITER))
    {
        data.extend((unit.len() as u32).to_be_bytes());
        data.extend(unit);
    }
    let mut out = Packet::copy(&data);
    out.set_pts(packet.pts());
    out.set_dts(packet.dts());
    out.set_duration(packet.duration());
    out.set_flags(packet.flags());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(times: &[(Micros, bool)]) -> Vec<Seen> {
        times
            .iter()
            .map(|&(t, key)| Seen {
                time: t * 40_000,
                key,
            })
            .collect()
    }

    #[test]
    fn a_cut_between_reordered_frames_does_not_end_cleanly() {
        // Stored order I P B B P B B.
        let gop = seen(&[
            (0, true),
            (3, false),
            (1, false),
            (2, false),
            (6, false),
            (4, false),
            (5, false),
        ]);
        assert!(ends_cleanly(&gop, 4 * 40_000));
        assert!(!ends_cleanly(&gop, 3 * 40_000));
        assert!(!ends_cleanly(&gop, 5 * 40_000));
    }

    #[test]
    fn an_open_keyframe_is_not_a_cut_point() {
        let open = seen(&[
            (0, true),
            (1, false),
            (4, true),
            (2, false),
            (3, false),
            (5, false),
        ]);
        assert!(!is_cut_point(&open, 4 * 40_000));
        assert!(!is_cut_point(&open, 40_000));
        assert!(is_cut_point(&open, 0));
        assert_eq!(on_screen(&open, 100_000), Some(80_000));
    }

    #[test]
    fn both_ways_of_storing_headers_read_the_same() {
        let plain = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3];
        let mp4 = [
            1, 100, 0, 40, 0xff, 0xe1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3,
        ];
        assert_eq!(headers(&plain), Some(vec![vec![0x67, 1, 2], vec![0x68, 3]]));
        assert_eq!(headers(&plain), headers(&mp4));
        assert_eq!(headers(&mp4[..9]), None);
    }

    #[test]
    fn packets_split_into_parts_and_bad_lengths_end_the_list() {
        let packet = [0, 0, 0, 2, 9, 1, 0, 0, 0, 1, 0x65, 0, 0, 0, 200, 1];
        let parts: Vec<&[u8]> = measured_units(&packet, 4).collect();
        assert_eq!(parts, [&[9, 1][..], &[0x65]]);
    }

    #[test]
    fn an_open_keyframe_is_not_where_copying_stops() {
        // Frames 2 and 3 are stored after keyframe 4 but show before it, so stopping there loses them.
        let around = seen(&[
            (4, true),
            (2, false),
            (3, false),
            (7, false),
            (5, false),
            (6, false),
        ]);
        assert!(!is_cut_point(&around, 4 * 40_000));
    }
}
