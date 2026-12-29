//! The open video: its edits, where the playhead is, and the picture on screen.

use crate::canvas::Canvas;
use crate::news::Picture;
use crate::preview::Scene;
use saycut_core::{EditError, Edits, Micros, Output, Timeline};
use saycut_media::Info;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Enough for many different cuts of one video. Small pictures, so this is a few megabytes.
const MOST_THUMBNAILS: usize = 240;

/// Less than one refresh of a 165 Hz screen.
const WOBBLE: Micros = 6_000;

pub struct Film {
    /// Tells answers about this video from answers about the one before.
    pub file: u64,
    pub name: String,
    pub info: Info,
    pub edits: Edits,
    /// Counts up with every change, to tell whether a save still matches.
    pub version: u64,
    pub timeline: Timeline,
    pub output: Output,
    /// The playhead, as a moment of the edited video.
    pub at: Micros,
    pub play: Play,
    /// Playing towards the start.
    pub back: bool,
    pub picture: Picture,
    /// Frames drawn ahead while playing.
    pub ahead: VecDeque<Picture>,
    /// No more frames are coming.
    pub ended: bool,
    /// Frames that were ready too late to be seen.
    pub dropped: usize,
    pub played: usize,
    pub keyframes: Option<Vec<Micros>>,
    pub thumbnails: HashMap<Micros, Arc<Canvas>>,
    pub asked: Vec<Micros>,
    pub saved: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Play {
    Paused,
    /// Waiting for the first frame and the sound, so they start together.
    Starting,
    Playing,
}

impl Film {
    pub fn new(file: u64, info: Info, picture: Picture) -> Result<Self, EditError> {
        let edits = Edits::new(info.source());
        Ok(Self {
            file,
            name: shown_name(&info.path),
            timeline: edits.timeline(),
            output: edits.output(1.0)?,
            info,
            edits,
            version: 0,
            at: 0,
            play: Play::Paused,
            back: false,
            picture,
            ahead: VecDeque::new(),
            ended: false,
            dropped: 0,
            played: 0,
            keyframes: None,
            thumbnails: HashMap::new(),
            asked: Vec::new(),
            saved: None,
        })
    }

    pub fn scene(&self) -> Scene {
        Scene {
            timeline: self.timeline.clone(),
            output: self.output,
            at: self.at,
        }
    }

    /// What to play. Playing back is playing the reversed video from the same frame.
    pub fn playing(&self) -> Scene {
        let mut scene = self.scene();
        if self.back {
            scene.timeline.reversed = !scene.timeline.reversed;
            scene.at = self.way_through(self.at);
            let output = &mut scene.output;
            (output.fade_in, output.fade_out) = (output.fade_out, output.fade_in);
        }
        scene
    }

    /// A moment of what is playing as one of the video, or the other way around.
    fn way_through(&self, at: Micros) -> Micros {
        if self.back {
            self.timeline.duration() - at
        } else {
            at
        }
    }

    /// Changes the edits, or nothing at all when the result couldn't be saved. The same frame stays on screen
    /// when it is still in the video, or else the nearest one.
    pub fn change(
        &mut self,
        change: impl FnOnce(&mut Edits) -> Result<(), EditError>,
    ) -> Result<(), EditError> {
        let mut edits = self.edits.clone();
        change(&mut edits)?;
        if edits.list() == self.edits.list() {
            return Ok(());
        }
        let (timeline, output) = (edits.timeline(), edits.output(1.0)?);
        let at = timeline.view_at(self.timeline.source_at(self.at));
        self.at = at.min(timeline.duration());
        self.version += 1;
        (self.edits, self.timeline, self.output) = (edits, timeline, output);
        self.saved = None;
        Ok(())
    }

    /// Moves the playhead to `now` and shows the frame for it. Returns whether the end was reached.
    pub fn follow(&mut self, now: Micros) -> bool {
        let duration = self.timeline.duration();
        let now = now.clamp(self.way_through(self.at), duration);
        self.at = self.way_through(now);
        let mut due = 0;
        // A frame that only just became due waits for the next refresh when another one is due too. Otherwise a
        // clock and a screen that wobble by a millisecond would skip frames and repeat others.
        let due_by = |due| now - if due > 0 { WOBBLE } else { 0 };
        while self
            .ahead
            .front()
            .is_some_and(|next| next.at <= due_by(due))
        {
            if let Some(next) = self.ahead.pop_front() {
                self.picture = next;
                due += 1;
            }
        }
        self.dropped += usize::saturating_sub(due, 1);
        self.played += due;
        now >= duration
    }

    /// The picture that stands for a moment of the original in the filmstrip.
    pub fn keyframe(&self, source: Micros) -> Micros {
        match self.keyframes.as_deref() {
            Some(times) if !times.is_empty() => {
                times[times.partition_point(|t| *t <= source).saturating_sub(1)]
            }
            _ => source,
        }
    }

    pub fn keep_thumbnail(&mut self, time: Micros, canvas: Arc<Canvas>) {
        if self.thumbnails.len() >= MOST_THUMBNAILS {
            let asked = &self.asked;
            self.thumbnails.retain(|time, _| asked.contains(time));
        }
        self.thumbnails.insert(time, canvas);
    }
}

/// A file's name without the invisible characters that turn text around, which can make it look like another name.
pub fn shown_name(path: &Path) -> String {
    let turns = |c: char| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.replace(turns, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_turn_itself_around() {
        let name = |path: &str| shown_name(Path::new(path));
        assert_eq!(name("C:/x\u{202e}4pm.exe"), "x4pm.exe");
        assert_eq!(name("C:/مقطع 🎬.mp4"), "مقطع 🎬.mp4");
    }
}
