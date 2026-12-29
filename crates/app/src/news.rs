//! What the workers tell the window. Everything slow happens on their side.

use crate::canvas::Canvas;
use crate::handed::Handed;
use eframe::egui::Context;
use saycut_brain::BrainError;
use saycut_core::{Micros, Understood};
use saycut_media::{Done, Info, MediaError};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

const WAITING: usize = 64;

/// One finished frame, already on the graphics card, and when it shows in the edited video.
pub struct Picture {
    pub at: Micros,
    pub canvas: Arc<Canvas>,
    /// The shape it should be shown in. The canvas itself is rounded to whole pixels.
    pub shape: (u32, u32),
}

pub enum News {
    /// From the file dialog. `None` when it was closed.
    Picked(Option<PathBuf>),
    /// A video from an agent, with edits to look over.
    Handed(Handed),
    Font {
        name: String,
        data: Vec<u8>,
    },
    /// `job` numbers let the window ignore answers to questions it no longer has.
    Opened {
        job: u64,
        opened: Result<(Box<Info>, Picture), MediaError>,
    },
    Picture {
        job: u64,
        picture: Result<Picture, MediaError>,
    },
    /// Every frame up to the end has been sent. There may have been none at all.
    Ended {
        job: u64,
    },
    Keyframes {
        file: u64,
        times: Vec<Micros>,
    },
    Thumbnail {
        file: u64,
        time: Micros,
        canvas: Arc<Canvas>,
    },
    Understood {
        file: u64,
        request: String,
        answer: Result<Understood, BrainError>,
    },
    Saved(Result<Done, MediaError>),
}

#[derive(Clone)]
pub struct Post {
    to: SyncSender<News>,
    context: Context,
}

impl Post {
    pub fn new(context: Context) -> (Self, Receiver<News>) {
        let (to, news) = sync_channel(WAITING);
        (Self { to, context }, news)
    }

    /// Wakes the window up. Fails only when it has closed, and then nobody needs the news.
    pub fn send(&self, news: News) {
        if self.to.send(news).is_ok() {
            self.context.request_repaint();
        }
    }

    pub fn wake(&self) {
        self.context.request_repaint();
    }
}
