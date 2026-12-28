//! Writing files. Sound and picture are written side by side, so nothing piles up in memory.

use crate::copy::CANT_JOIN;
use crate::error::While;
use crate::probe::address;
use crate::sound::{PacketSender, Sound};
use crate::{MICROS, MediaError};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::context::Output;
use ffmpeg_next::{Packet, Rational, Rescale, codec, encoder};
use saycut_core::Micros;
use std::path::Path;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::Scope;

/// Sound packets waiting for the picture to catch up.
const QUEUED: usize = 64;

pub(crate) struct Muxer {
    output: Output,
    video: Option<Track>,
    audio: Option<(Track, Receiver<Result<Packet, MediaError>>)>,
    /// How far the sound has been written.
    heard: Micros,
}

/// One stream of the file. `base` is what its packets count in before they are written.
struct Track {
    index: usize,
    base: Rational,
    last: i64,
}

impl Muxer {
    /// `path` is already ours. The sound is made on a thread of `scope` and stops when this is dropped.
    pub fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
        path: &Path,
        format: &str,
        video: Option<(codec::Parameters, Rational)>,
        sound: Option<Sound>,
    ) -> Result<Self, MediaError> {
        let mut output = ffmpeg::format::output_as(&address(path)?, format).map_err(cant_write)?;
        let video = video
            .map(|(parameters, base)| add(&mut output, parameters, base))
            .transpose()?;
        let audio = sound
            .map(|sound| {
                let track = add(&mut output, sound.parameters()?, sound.base())?;
                let (sender, packets): (PacketSender, _) = sync_channel(QUEUED);
                scope.spawn(move || sound.run(&sender));
                Ok::<_, MediaError>((track, packets))
            })
            .transpose()?;
        output.write_header().map_err(cant_write)?;
        Ok(Self {
            output,
            video,
            audio,
            heard: Micros::MIN,
        })
    }

    pub fn video(&mut self, packet: Packet) -> Result<(), MediaError> {
        let Some(mut track) = self.video.take() else {
            return Ok(());
        };
        let time = packet.dts().unwrap_or(0).rescale(track.base, MICROS);
        while self.heard <= time && self.audio.is_some() {
            self.sound()?;
        }
        let written = track.write(packet, &mut self.output);
        self.video = Some(track);
        written
    }

    /// Writes one packet of sound, waiting for it if needed. False when there is no more.
    pub fn sound(&mut self) -> Result<bool, MediaError> {
        let Some((mut track, packets)) = self.audio.take() else {
            return Ok(false);
        };
        let Ok(packet) = packets.recv() else {
            return Ok(false);
        };
        let packet = packet?;
        self.heard = packet.dts().unwrap_or(0).rescale(track.base, MICROS);
        track.write(packet, &mut self.output)?;
        self.audio = Some((track, packets));
        Ok(true)
    }

    pub fn heard(&self) -> Micros {
        self.heard
    }

    pub fn finish(mut self) -> Result<(), MediaError> {
        while self.sound()? {}
        self.output.write_trailer().map_err(cant_write)
    }
}

impl Track {
    fn write(&mut self, mut packet: Packet, output: &mut Output) -> Result<(), MediaError> {
        let base = output
            .stream(self.index)
            .ok_or(ffmpeg::Error::StreamNotFound)
            .while_("saving")?
            .time_base();
        packet.rescale_ts(self.base, base);
        // Joined pieces can meet on the same tick. Players need decoding times that only go up.
        let dts = packet
            .dts()
            .or(packet.pts())
            .unwrap_or(0)
            .max(self.last.saturating_add(1));
        if packet.pts().is_some_and(|pts| pts < dts) {
            return Err(CANT_JOIN);
        }
        self.last = dts;
        packet.set_dts(Some(dts));
        packet.set_stream(self.index);
        packet.set_position(-1);
        packet.write_interleaved(output).map_err(cant_write)
    }
}

fn add(
    output: &mut Output,
    parameters: codec::Parameters,
    base: Rational,
) -> Result<Track, MediaError> {
    // What came in may still belong to the file being read.
    let mut parameters = parameters.clone();
    // SAFETY: the copy is ours alone. The tag is a plain number, and 0 lets the file format choose.
    unsafe {
        let p = parameters.as_mut_ptr();
        let tag = (*p).codec_tag.to_le_bytes();
        // Apple's players only open HEVC tagged hvc1. Tags that promise in-band headers have to stay.
        if !matches!(&tag, b"hev1" | b"avc3") {
            (*p).codec_tag = if (*p).codec_id == codec::Id::HEVC.into() {
                u32::from_le_bytes(*b"hvc1")
            } else {
                0
            };
        }
    }
    let mut stream = output
        .add_stream(encoder::find(codec::Id::None))
        .while_("saving")?;
    stream.set_parameters(parameters);
    stream.set_time_base(base);
    Ok(Track {
        index: stream.index(),
        base,
        last: i64::MIN,
    })
}

fn cant_write(error: ffmpeg::Error) -> MediaError {
    let full = matches!(error, ffmpeg::Error::Other { errno } if errno == ffmpeg::error::ENOSPC);
    MediaError::CantWrite(if full {
        "the disk is full".into()
    } else {
        error.to_string().to_lowercase()
    })
}
