use crate::time::{Micros, clock};
use std::fmt;

/// Every message says what was wrong and, where it helps, what is allowed. One line each.
#[derive(Debug, Clone, PartialEq)]
pub enum EditError {
    /// Something in the edit itself: a missing field, a bad value, a field that doesn't belong.
    Invalid(String),
    PastEnd {
        field: &'static str,
        time: Micros,
        duration: Micros,
    },
    NothingLeft {
        duration: Micros,
    },
    NoSound,
    GifTooLong,
    /// The chip is gone, or can't take that change.
    NoSuchEdit,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) => f.write_str(why),
            Self::PastEnd {
                field,
                time,
                duration,
            } => {
                write!(
                    f,
                    "`{field}` is {} but the video is {} long.",
                    clock(*time),
                    clock(*duration)
                )
            }
            Self::NothingLeft { duration } => {
                write!(
                    f,
                    "Nothing would be left. The video is {} long.",
                    clock(*duration)
                )
            }
            Self::NoSound => f.write_str("There is no sound to save."),
            Self::GifTooLong => f.write_str("GIFs work up to 20 seconds. Add a time range."),
            Self::NoSuchEdit => f.write_str("That edit can't be changed that way."),
        }
    }
}

impl std::error::Error for EditError {}
