//! What a chip says, and what someone may type over it.

use crate::action::{Effect, Fit, Format, HEIGHTS, Ratio, Turn, within};
use crate::edits::{EditKind, RangeOp};
use crate::error::EditError;
use crate::time::{Micros, SECOND, clock, length, number, parse_time};
use crate::timeline::{Span, Timeline};

/// Ranges are worded by `range_label`, because their times depend on the edits before them.
pub fn label(kind: EditKind) -> String {
    match kind {
        EditKind::Range { span, .. } => format!("{} to {}", clock(span.from), clock(span.to)),
        EditKind::Reframe { ratio, fit, .. } => {
            let shape = match ratio {
                Ratio::Vertical => "Vertical",
                Ratio::Widescreen => "Widescreen",
                Ratio::Square => "Square",
                Ratio::Portrait => "4:5",
            };
            format!("{shape}{}", if fit == Fit::Pad { BARS } else { "" })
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

const BARS: &str = " with bars";

pub fn range_label(before: &Timeline, span: Span, trim: bool) -> String {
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

/// `text` is in small letters. It may leave out what the chip already says: `2` is enough for a speed.
pub fn reworded(kind: EditKind, before: &Timeline, text: &str) -> Result<EditKind, EditError> {
    let hint = |hint: &str| EditError::Invalid(hint.into());
    let value = |words: &[&str]| {
        let rest = words
            .iter()
            .fold(text.to_string(), |text, word| text.replace(word, ""));
        number(rest.trim())
    };
    match kind {
        EditKind::Range { op, span, .. } => range(op, span, before, text),
        EditKind::Speed { .. } => value(&["speed", "x"])
            .and_then(|factor| within("", factor, 0.1, 10.0).ok())
            .map(|factor| EditKind::Speed { factor })
            .ok_or_else(|| hint("Speed goes from 0.1x to 10x.")),
        EditKind::Volume { .. } if text == "mute" => Ok(EditKind::Volume { percent: 0.0 }),
        EditKind::Volume { .. } => value(&["volume", "%"])
            .and_then(|percent| within("", percent, 0.0, 1000.0).ok())
            .map(|percent| EditKind::Volume { percent })
            .ok_or_else(|| hint("Volume goes from 0% to 1000%.")),
        EditKind::Compress { .. } => value(&["under", "mb"])
            .and_then(|mb| within("", mb, 0.1, 5000.0).ok())
            .map(|mb| EditKind::Compress { mb })
            .ok_or_else(|| hint("The size goes from 0.1 MB to 5000 MB.")),
        EditKind::Resize { .. } => value(&["p"])
            .and_then(|height| HEIGHTS.into_iter().find(|h| f64::from(*h) == height))
            .map(|height| EditKind::Resize { height })
            .ok_or_else(|| hint("Sizes are 360p, 480p, 720p and 1080p.")),
        EditKind::Reframe { x, y, .. } => {
            let (shape, fit) = match text.strip_suffix(BARS) {
                Some(shape) => (shape, Fit::Pad),
                None => (text, Fit::Crop),
            };
            Ratio::ALL
                .into_iter()
                .map(|ratio| (ratio, EditKind::Reframe { ratio, fit, x, y }))
                .find(|(ratio, kind)| {
                    ratio.as_str() == shape || label(*kind).to_lowercase() == text
                })
                .map(|(_, kind)| kind)
                .ok_or_else(|| hint("Shapes are vertical, widescreen, square and 4:5."))
        }
        EditKind::Turn(_) => named(Turn::ALL.map(EditKind::Turn), text)
            .ok_or_else(|| hint("Turns are rotate left, rotate right, upside down and mirror.")),
        EditKind::Effect(_) => named(Effect::ALL.map(EditKind::Effect), text)
            .ok_or_else(|| hint("Effects are black and white, reverse, fade in and fade out.")),
        EditKind::Export(_) => named(Format::ALL.map(EditKind::Export), text)
            .ok_or_else(|| hint("It can be a GIF or an MP3.")),
    }
}

fn named<const N: usize>(kinds: [EditKind; N], text: &str) -> Option<EditKind> {
    kinds
        .into_iter()
        .find(|kind| label(*kind).to_lowercase() == text)
}

/// `first 5s`, `last 5s` or `0:04 to 0:18`, with or without keep or cut before it.
fn range(op: RangeOp, span: Span, before: &Timeline, text: &str) -> Result<EditKind, EditError> {
    let hint = || EditError::Invalid("Try a range like 0:04 to 0:18, first 5s or last 5s.".into());
    let (op, text) = match text.split_once(' ') {
        Some(("keep", rest)) => (RangeOp::Keep, rest.trim()),
        Some(("cut", rest)) => (RangeOp::Cut, rest.trim()),
        _ => (op, text),
    };
    let duration = before.duration();
    let shown = before.view_span(span);
    // Labels are rounded. A time that still reads the same stays exactly where it was.
    let keep = |time: Micros, was: Micros| if clock(time) == clock(was) { was } else { time };
    let time = |text: &str| parse_time(text).ok_or_else(hint);
    let (from, to, trim) = if let Some(text) = text.strip_prefix("first ") {
        (0, keep(time(text)?, shown.1), true)
    } else if let Some(text) = text.strip_prefix("last ") {
        let length = keep(time(text)?, duration - shown.0);
        ((duration - length).max(0), duration, true)
    } else {
        let (from, to) = text.split_once(" to ").ok_or_else(hint)?;
        let to = match to.trim() {
            "end" | "the end" => duration,
            to => keep(time(to)?, shown.1),
        };
        (keep(time(from)?, shown.0), to, false)
    };
    if from >= duration {
        return Err(EditError::PastEnd {
            field: "from",
            time: from,
            duration,
        });
    }
    let to = to.min(duration);
    if from >= to {
        return Err(hint());
    }
    Ok(EditKind::Range {
        op,
        span: before.source_span(from, to),
        trim,
    })
}
