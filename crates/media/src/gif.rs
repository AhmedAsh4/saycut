//! GIFs. Two passes: one to choose 256 colours for the whole clip, one to draw with them.

use crate::MICROS;
use crate::MediaError;
use crate::encode::TICKS;
use crate::error::While;
use crate::frames::Pixels;
use crate::video::AGAIN;
use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::{Packet, Rational, Rescale, codec, encoder, filter, frame};
use saycut_core::Micros;

const STEP: &str = "making the GIF";
/// GIFs count time in hundredths of a second.
const HUNDREDTHS: Rational = Rational(1, 100);

fn graph(
    size: (u32, u32),
    inputs: &[(&str, (u32, u32))],
    chain: &str,
) -> Result<filter::Graph, MediaError> {
    let find = |name| {
        filter::find(name)
            .ok_or(ffmpeg::Error::FilterNotFound)
            .while_(STEP)
    };
    let mut graph = filter::Graph::new();
    for (name, own) in inputs {
        let (w, h) = if *name == "in" { size } else { *own };
        let source = format!("video_size={w}x{h}:pix_fmt=rgba:time_base=1/90000:pixel_aspect=1/1");
        graph.add(&find("buffer")?, name, &source).while_(STEP)?;
    }
    graph.add(&find("buffersink")?, "out", "").while_(STEP)?;
    let mut parser = graph.input("out", 0).while_(STEP)?;
    for (name, _) in inputs {
        parser = parser.output(name, 0).while_(STEP)?;
    }
    parser.parse(chain).while_(STEP)?;
    graph.validate().while_(STEP)?;
    Ok(graph)
}

fn push(graph: &mut filter::Graph, name: &str, frame: &frame::Video) -> Result<(), MediaError> {
    let mut source = graph
        .get(name)
        .ok_or(ffmpeg::Error::FilterNotFound)
        .while_(STEP)?;
    source.source().add(frame).while_(STEP)
}

fn close(graph: &mut filter::Graph, name: &str) -> Result<(), MediaError> {
    let mut source = graph
        .get(name)
        .ok_or(ffmpeg::Error::FilterNotFound)
        .while_(STEP)?;
    source.source().flush().while_(STEP)
}

/// The next finished picture, or `None` until more goes in.
fn pull(graph: &mut filter::Graph) -> Result<Option<frame::Video>, MediaError> {
    let mut out = frame::Video::empty();
    let mut sink = graph
        .get("out")
        .ok_or(ffmpeg::Error::FilterNotFound)
        .while_(STEP)?;
    match sink.sink().frame(&mut out) {
        Ok(()) => Ok(Some(out)),
        Err(AGAIN | ffmpeg::Error::Eof) => Ok(None),
        Err(error) => Err(error).while_(STEP),
    }
}

pub(crate) fn picture(size: (u32, u32), at: Micros, pixels: &Pixels<'_>) -> frame::Video {
    let mut frame = frame::Video::new(Pixel::RGBA, size.0, size.1);
    let (stride, row) = (frame.stride(0), size.0 as usize * 4);
    if let Some(&(from, from_stride)) = pixels.first() {
        for (to, from) in frame
            .data_mut(0)
            .chunks_mut(stride)
            .zip(from.chunks(from_stride))
        {
            to[..row].copy_from_slice(&from[..row]);
        }
    }
    frame.set_pts(Some(at.rescale(MICROS, TICKS)));
    frame
}

/// First pass: looks at every frame, then picks the colours.
pub(crate) struct Palette {
    graph: filter::Graph,
    size: (u32, u32),
}

impl Palette {
    pub fn new(size: (u32, u32)) -> Result<Self, MediaError> {
        Ok(Self {
            graph: graph(size, &[("in", size)], "palettegen=stats_mode=diff")?,
            size,
        })
    }

    pub fn add(&mut self, at: Micros, pixels: &Pixels<'_>) -> Result<(), MediaError> {
        push(&mut self.graph, "in", &picture(self.size, at, pixels))
    }

    pub fn finish(mut self) -> Result<frame::Video, MediaError> {
        close(&mut self.graph, "in")?;
        pull(&mut self.graph)?
            .ok_or(ffmpeg::Error::Eof)
            .while_(STEP)
    }
}

/// Second pass: draws each frame with those colours.
pub(crate) struct GifEncoder {
    graph: filter::Graph,
    encoder: encoder::video::Encoder,
    size: (u32, u32),
}

impl GifEncoder {
    pub fn open(size: (u32, u32), palette: &frame::Video) -> Result<Self, MediaError> {
        let inputs = [
            ("in", size),
            ("colours", (palette.width(), palette.height())),
        ];
        let chain = "[in][colours]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle[out]";
        let mut graph = graph(size, &inputs, chain)?;
        push(&mut graph, "colours", palette)?;
        close(&mut graph, "colours")?;
        let codec = encoder::find(codec::Id::GIF)
            .ok_or(ffmpeg::Error::EncoderNotFound)
            .while_(STEP)?;
        let mut context = codec::Context::new_with_codec(codec);
        context.set_time_base(HUNDREDTHS);
        let mut encoder = context.encoder().video().while_(STEP)?;
        encoder.set_width(size.0);
        encoder.set_height(size.1);
        encoder.set_format(Pixel::PAL8);
        Ok(Self {
            graph,
            encoder: encoder.open_as(codec).while_(STEP)?,
            size,
        })
    }

    pub fn parameters(&self) -> (codec::Parameters, Rational) {
        (codec::Parameters::from(&self.encoder), HUNDREDTHS)
    }

    pub fn send(
        &mut self,
        at: Micros,
        until: Micros,
        pixels: &Pixels<'_>,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        push(&mut self.graph, "in", &picture(self.size, at, pixels))?;
        let hundredths = |t: Micros| t.rescale(MICROS, HUNDREDTHS);
        while let Some(mut frame) = pull(&mut self.graph)? {
            let time = frame
                .pts()
                .map_or(hundredths(at), |t| t.rescale(TICKS, HUNDREDTHS));
            frame.set_pts(Some(time));
            self.encoder.send_frame(&frame).while_(STEP)?;
            self.pass_on(hundredths(until) - hundredths(at), out)?;
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        close(&mut self.graph, "in")?;
        self.encoder.send_eof().while_(STEP)?;
        self.pass_on(0, out)
    }

    fn pass_on(
        &mut self,
        length: i64,
        out: &mut impl FnMut(Packet) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.set_duration(length);
                    out(packet)?;
                }
                Err(AGAIN | ffmpeg::Error::Eof) => return Ok(()),
                Err(error) => return Err(error).while_(STEP),
            }
        }
    }
}
