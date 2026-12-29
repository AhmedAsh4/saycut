//! The edit list and everything derived from it. No I/O, no UI, no unsafe.

mod action;
mod chip;
mod edits;
mod error;
mod output;
mod parse;
mod time;
mod timeline;

pub use action::{Action, EditSpec, Effect, Fit, Format, Ratio, TrimMode, Turn};
pub use edits::{Chip, Edge, Edit, EditId, EditKind, Edits, PastEnd, RangeOp};
pub use error::EditError;
pub use output::{Bitrate, Frame, Orientation, Output, Rect, Source};
pub use parse::{Understood, understand};
pub use time::{Micros, clock, parse_time};
pub use timeline::{Span, Timeline};
