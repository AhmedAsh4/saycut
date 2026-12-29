//! Reading, decoding and saving video. Everything that touches FFmpeg is in here.

mod audio;
mod copy;
mod encode;
mod error;
mod export;
mod file;
mod frames;
mod gif;
mod mux;
mod probe;
mod sound;
mod still;
mod tempo;
mod video;

pub use audio::EditedAudio;
pub use error::MediaError;
pub use export::{Done, Plan, Route, best_decode, export, look, plan};
pub use file::beside;
pub use frames::{EditedFrames, Shot};
pub use probe::{Info, probe};
pub use still::stills;
pub use video::{Decode, VideoFrame, VideoReader};

use ffmpeg_next as ffmpeg;
use saycut_core::Micros;

/// A video that stops this much before it should has lost its end.
const MISSING: Micros = 1_000_000;
/// Frames that would show for less than this are rounding, not frames.
const BLINK: Micros = 1_000;
const MICROS: ffmpeg::Rational = ffmpeg::Rational(1, 1_000_000);

/// FFmpeg writes its own messages to stderr. Ours are enough.
fn quiet() {
    ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Quiet);
}
