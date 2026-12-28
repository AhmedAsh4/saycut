//! Turns decoded planes into the finished picture on the GPU. The preview and the export share it.

mod gpu;
mod look;
mod target;

pub use gpu::Gpu;
pub use look::{Colour, Layout, Light, Look, Matrix, Plane, Planes};
pub use target::{Renderer, Target, TargetKind};
pub use wgpu;

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// Neither a graphics card nor Windows' software renderer would start.
    NoGpu,
    /// The graphics card stopped or ran out of memory part-way.
    Lost(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoGpu => {
                f.write_str("Couldn't start the graphics card. Updating its driver may help.")
            }
            Self::Lost(why) => write!(f, "The graphics card stopped responding ({why})."),
        }
    }
}

impl std::error::Error for RenderError {}
