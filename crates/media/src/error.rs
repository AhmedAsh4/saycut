use ffmpeg_next as ffmpeg;
use saycut_core::{EditError, Micros, clock};
use saycut_render::RenderError;
use std::fmt;

/// One plain line each. Nothing from inside the file is ever repeated.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaError {
    NotFound,
    /// Not a video, or too damaged to read.
    Unreadable,
    /// The end of the file is missing.
    Incomplete,
    NoVideo,
    /// A codec this build can't decode.
    UnknownCodec,
    /// Reading failed part-way.
    Damaged(Micros),
    CantWrite(String),
    /// Nothing on this computer can make H.264.
    NoEncoder,
    Cancelled,
    Edit(EditError),
    Render(RenderError),
    Internal(&'static str, ffmpeg::Error),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("That file isn't there."),
            Self::Unreadable => {
                f.write_str("Can't read this file. It may be damaged, or not a video.")
            }
            Self::Incomplete => f.write_str(
                "This video is incomplete. Its end is missing, so try copying it again.",
            ),
            Self::NoVideo => f.write_str("There is no video in this file."),
            Self::UnknownCodec => f.write_str("Can't open this kind of video."),
            Self::Damaged(at) => write!(f, "This video is damaged around {}.", clock(*at)),
            Self::CantWrite(why) => write!(f, "Can't save the video: {why}."),
            Self::NoEncoder => f.write_str(
                "Windows can't make videos here. Installing its Media Feature Pack fixes that.",
            ),
            Self::Cancelled => f.write_str("Cancelled."),
            Self::Edit(error) => error.fmt(f),
            Self::Render(error) => error.fmt(f),
            Self::Internal(step, error) => {
                write!(f, "Something went wrong while {step} ({error}).")
            }
        }
    }
}

impl std::error::Error for MediaError {}

impl From<EditError> for MediaError {
    fn from(error: EditError) -> Self {
        Self::Edit(error)
    }
}

impl From<RenderError> for MediaError {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

/// Says what was happening when FFmpeg failed.
pub(crate) trait While<T> {
    fn while_(self, step: &'static str) -> Result<T, MediaError>;
}

impl<T> While<T> for Result<T, ffmpeg::Error> {
    fn while_(self, step: &'static str) -> Result<T, MediaError> {
        self.map_err(|error| MediaError::Internal(step, error))
    }
}
