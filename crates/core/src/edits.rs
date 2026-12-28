//! The edit list. It is the only state; the timeline, chips and output are worked out from it.

use crate::action::{Action, Effect, Fit, Format, Ratio, TrimMode, Turn};
use crate::error::EditError;
use crate::output::{Output, Source};
use crate::time::{Micros, SECOND, clock, length};
use crate::timeline::{Span, Timeline};
use std::mem::discriminant;

pub type EditId = u32;

/// Shorter pieces than this are dropped, so a cut never leaves a single flashing frame.
const SHORTEST: Micros = SECOND / 25;
/// Times are shown to a tenth of a second, so "to the end" may be this far past it.
const SLACK: Micros = SECOND / 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeOp {
    Keep,
    Cut,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EditKind {
    /// Always source time, so no other edit can move it. `trim` only remembers how it was asked for.
    Range {
        op: RangeOp,
        span: Span,
        trim: bool,
    },
    Reframe {
        ratio: Ratio,
        fit: Fit,
        x: f64,
        y: f64,
    },
    Resize {
        height: u32,
    },
    Speed {
        factor: f64,
    },
    Volume {
        percent: f64,
    },
    Turn(Turn),
    Effect(Effect),
    Compress {
        mb: f64,
    },
    Export(Format),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edit {
    pub id: EditId,
    /// Edits asked for together share a number and were all about the same video.
    pub request: u32,
    pub kind: EditKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub id: EditId,
    pub label: String,
    /// Can flip between Keep and Cut.
    pub swappable: bool,
}

/// What to do with a time after the end: people get the nearest sensible edit, agents get an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastEnd {
    Clamp,
    Refuse,
}

#[derive(Debug, Clone)]
pub struct Edits {
    source: Source,
    list: Vec<Edit>,
    undo: Vec<Vec<Edit>>,
    redo: Vec<Vec<Edit>>,
    next: u32,
}

impl Edits {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            list: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            next: 1,
        }
    }

    pub fn list(&self) -> &[Edit] {
        &self.list
    }

    pub fn source(&self) -> Source {
        self.source
    }

    pub fn timeline(&self) -> Timeline {
        timeline(&self.list, self.source.duration)
    }

    /// The finished video. `squeeze` below 1 lowers the bitrate for another try at a size limit.
    pub fn output(&self, squeeze: f64) -> Result<Output, EditError> {
        Output::plan(&self.list, &self.timeline(), self.source, squeeze)
    }

    /// Applies one request, all of it or none. Every time in it is about the video as it is now.
    pub fn apply(&mut self, actions: &[Action], past_end: PastEnd) -> Result<(), EditError> {
        let now = self.timeline();
        let request = self.next;
        let mut list = self.list.clone();
        for (id, action) in (request..).zip(actions) {
            add(
                &mut list,
                Edit {
                    id,
                    request,
                    kind: resolve(*action, &now, past_end)?,
                },
            );
        }
        let exports = actions.iter().any(|a| matches!(a, Action::Export(_)));
        self.commit(list, exports)?;
        self.next += actions.len() as u32;
        Ok(())
    }

    pub fn remove(&mut self, id: EditId) -> Result<(), EditError> {
        self.position(id)?;
        self.commit(
            self.list.iter().filter(|e| e.id != id).copied().collect(),
            false,
        )
    }

    /// Turns Keep into Cut and back.
    pub fn swap(&mut self, id: EditId) -> Result<(), EditError> {
        let at = self.position(id)?;
        let EditKind::Range { op, span, trim } = self.list[at].kind else {
            return Err(EditError::NoSuchEdit);
        };
        let op = match op {
            RangeOp::Keep => RangeOp::Cut,
            RangeOp::Cut => RangeOp::Keep,
        };
        self.replace(at, EditKind::Range { op, span, trim })
    }

    /// Changes a chip's value. Times are read the way its label shows them.
    pub fn set(&mut self, id: EditId, action: Action, past_end: PastEnd) -> Result<(), EditError> {
        let at = self.position(id)?;
        let kind = resolve(action, &self.before(self.list[at]), past_end)?;
        if discriminant(&kind) != discriminant(&self.list[at].kind) {
            return Err(EditError::NoSuchEdit);
        }
        let taken = |e: &Edit| e.id != id && e.kind == kind;
        if matches!(kind, EditKind::Effect(_)) && self.list.iter().any(taken) {
            return Err(EditError::NoSuchEdit);
        }
        self.replace(at, kind)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        step(&mut self.undo, &mut self.list, &mut self.redo)
    }

    pub fn redo(&mut self) -> bool {
        step(&mut self.redo, &mut self.list, &mut self.undo)
    }

    pub fn chips(&self) -> Vec<Chip> {
        self.list
            .iter()
            .map(|edit| Chip {
                id: edit.id,
                label: self.label(*edit),
                swappable: matches!(edit.kind, EditKind::Range { .. }),
            })
            .collect()
    }

    /// The video this edit was asked about: everything requested before it.
    fn before(&self, edit: Edit) -> Timeline {
        let earlier: Vec<Edit> = self
            .list
            .iter()
            .filter(|e| e.request < edit.request)
            .copied()
            .collect();
        timeline(&earlier, self.source.duration)
    }

    fn position(&self, id: EditId) -> Result<usize, EditError> {
        self.list
            .iter()
            .position(|e| e.id == id)
            .ok_or(EditError::NoSuchEdit)
    }

    fn replace(&mut self, at: usize, kind: EditKind) -> Result<(), EditError> {
        let mut list = self.list.clone();
        list[at].kind = kind;
        self.commit(list, false)
    }

    /// Asking for an export that can't work is refused. Making one impossible later, by removing the range
    /// that kept a GIF short, is allowed: chips can always be removed, and `output` says what is wrong.
    fn commit(&mut self, list: Vec<Edit>, exports: bool) -> Result<(), EditError> {
        if list == self.list {
            return Ok(());
        }
        let after = timeline(&list, self.source.duration);
        if after.segments.is_empty() {
            return Err(EditError::NothingLeft {
                duration: self.timeline().duration(),
            });
        }
        if exports {
            Output::plan(&list, &after, self.source, 1.0)?;
        }
        self.undo.push(std::mem::replace(&mut self.list, list));
        self.redo.clear();
        Ok(())
    }

    fn label(&self, edit: Edit) -> String {
        match edit.kind {
            EditKind::Range { op, span, trim } => {
                let verb = if op == RangeOp::Keep { "Keep" } else { "Cut" };
                format!("{verb} {}", range_label(&self.before(edit), span, trim))
            }
            EditKind::Reframe { ratio, fit, .. } => {
                let shape = match ratio {
                    Ratio::Vertical => "Vertical",
                    Ratio::Widescreen => "Widescreen",
                    Ratio::Square => "Square",
                    Ratio::Portrait => "4:5",
                };
                format!("{shape}{}", if fit == Fit::Pad { " with bars" } else { "" })
            }
            EditKind::Resize { height } => format!("{height}p"),
            EditKind::Speed { factor } => format!("{factor}x speed"),
            EditKind::Volume { percent: 0.0 } => "Mute".into(),
            EditKind::Volume { percent } => format!("Volume {percent}%"),
            EditKind::Turn(Turn::Left) => "Rotate left".into(),
            EditKind::Turn(Turn::Right) => "Rotate right".into(),
            EditKind::Turn(Turn::UpsideDown) => "Upside down".into(),
            EditKind::Turn(Turn::Mirror) => "Mirror".into(),
            EditKind::Effect(Effect::BlackAndWhite) => "Black and white".into(),
            EditKind::Effect(Effect::Reverse) => "Reverse".into(),
            EditKind::Effect(Effect::FadeIn) => "Fade in".into(),
            EditKind::Effect(Effect::FadeOut) => "Fade out".into(),
            EditKind::Compress { mb } => format!("Under {mb} MB"),
            EditKind::Export(Format::Gif) => "GIF".into(),
            EditKind::Export(Format::Mp3) => "MP3".into(),
        }
    }
}

fn step(from: &mut Vec<Vec<Edit>>, list: &mut Vec<Edit>, to: &mut Vec<Vec<Edit>>) -> bool {
    let Some(previous) = from.pop() else {
        return false;
    };
    to.push(std::mem::replace(list, previous));
    true
}

fn range_label(before: &Timeline, span: Span, trim: bool) -> String {
    let (from, to) = before.view_span(span);
    // Edges can be off by a rounded microsecond or two after a speed change.
    let near = |a: Micros, b: Micros| (a - b).abs() < SECOND / 1000;
    if from >= to {
        format!("{} to {}", clock(span.from), clock(span.to))
    } else if trim && near(from, 0) {
        format!("first {}", length(to))
    } else if trim && near(to, before.duration()) {
        format!("last {}", length(to - from))
    } else {
        format!("{} to {}", clock(from), clock(to))
    }
}

/// Ranges and turns add up, effects are on or off, and anything else replaces the one before it.
fn add(list: &mut Vec<Edit>, edit: Edit) {
    match edit.kind {
        EditKind::Range { .. } | EditKind::Turn(_) => {}
        EditKind::Effect(_) if list.iter().any(|e| e.kind == edit.kind) => return,
        EditKind::Effect(_) => {}
        _ => list.retain(|e| discriminant(&e.kind) != discriminant(&edit.kind)),
    }
    list.push(edit);
}

/// Ties an edit to the source. Only ranges depend on the video they were asked about.
fn resolve(action: Action, now: &Timeline, past_end: PastEnd) -> Result<EditKind, EditError> {
    let duration = now.duration();
    let limit = |field: &'static str, time: Micros| {
        if past_end == PastEnd::Refuse && time > duration + SLACK {
            Err(EditError::PastEnd {
                field,
                time,
                duration,
            })
        } else {
            Ok(time.min(duration))
        }
    };
    let range = |op: RangeOp, from: Micros, to: Micros, trim: bool| {
        Ok(EditKind::Range {
            op,
            span: now.source_span(from, to),
            trim,
        })
    };
    let between = |op: RangeOp, from: Micros, to: Micros| {
        if from >= duration {
            return Err(EditError::PastEnd {
                field: "from",
                time: from,
                duration,
            });
        }
        range(op, from, limit("to", to)?, false)
    };
    match action {
        Action::Trim { time: 0, .. } => {
            Err(EditError::Invalid("`time` must be more than 0.".into()))
        }
        Action::Trim { mode, time } => {
            let time = limit("time", time)?;
            match mode {
                TrimMode::RemoveStart => range(RangeOp::Cut, 0, time, true),
                TrimMode::RemoveEnd => range(RangeOp::Cut, duration - time, duration, true),
                TrimMode::KeepStart => range(RangeOp::Keep, 0, time, true),
                TrimMode::KeepEnd => range(RangeOp::Keep, duration - time, duration, true),
            }
        }
        Action::Keep { from, to } => between(RangeOp::Keep, from, to),
        Action::Cut { from, to } => between(RangeOp::Cut, from, to),
        Action::Reframe { ratio, fit, x, y } => Ok(EditKind::Reframe { ratio, fit, x, y }),
        Action::Resize { height } => Ok(EditKind::Resize { height }),
        Action::Speed { factor } => Ok(EditKind::Speed { factor }),
        Action::Volume { percent } => Ok(EditKind::Volume { percent }),
        Action::Turn(turn) => Ok(EditKind::Turn(turn)),
        Action::Effect(effect) => Ok(EditKind::Effect(effect)),
        Action::Compress { mb } => Ok(EditKind::Compress { mb }),
        Action::Export(format) => Ok(EditKind::Export(format)),
    }
}

fn timeline(list: &[Edit], duration: Micros) -> Timeline {
    let factor = list.iter().rev().find_map(|e| match e.kind {
        EditKind::Speed { factor } => Some(factor),
        _ => None,
    });
    Timeline {
        segments: kept(list, duration),
        factor: factor.unwrap_or(1.0),
        reversed: list
            .iter()
            .any(|e| e.kind == EditKind::Effect(Effect::Reverse)),
    }
}

/// Keeps from one request add up, keeps from separate requests narrow each other, and cuts always win.
/// None of that depends on the order within a request.
fn kept(list: &[Edit], duration: Micros) -> Vec<Span> {
    let whole = vec![Span {
        from: 0,
        to: duration,
    }];
    let ranges: Vec<(u32, RangeOp, Span)> = list
        .iter()
        .filter_map(|e| match e.kind {
            EditKind::Range { op, span, .. } => Some((e.request, op, span)),
            _ => None,
        })
        .collect();
    if ranges.is_empty() {
        return whole;
    }
    let mut requests: Vec<u32> = ranges.iter().map(|r| r.0).collect();
    requests.dedup();
    let mut segments = whole;
    for request in requests {
        let keeps: Vec<Span> = ranges
            .iter()
            .filter(|r| r.0 == request && r.1 == RangeOp::Keep)
            .map(|r| r.2)
            .collect();
        if !keeps.is_empty() {
            let keeps = join(keeps);
            segments = segments
                .iter()
                .flat_map(|s| keeps.iter().map(|k| s.overlap(*k)))
                .filter(|s| !s.is_empty())
                .collect();
        }
    }
    for (_, _, cut) in ranges.iter().filter(|r| r.1 == RangeOp::Cut) {
        segments = segments
            .iter()
            .flat_map(|s| {
                [
                    Span {
                        from: s.from,
                        to: s.to.min(cut.from),
                    },
                    Span {
                        from: s.from.max(cut.to),
                        to: s.to,
                    },
                ]
            })
            .filter(|s| !s.is_empty())
            .collect();
    }
    segments.retain(|s| s.len() >= SHORTEST);
    segments
}

/// Sorts spans and merges the ones that touch or overlap.
fn join(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|s| s.from);
    let mut joined: Vec<Span> = Vec::new();
    for span in spans {
        match joined.last_mut() {
            Some(last) if span.from <= last.to => last.to = last.to.max(span.to),
            _ => joined.push(span),
        }
    }
    joined
}
