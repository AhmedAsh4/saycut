//! Which source time shows at which moment of the edited video, and back.

use crate::time::Micros;

/// A stretch of source time. `to` is not included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: Micros,
    pub to: Micros,
}

impl Span {
    pub fn len(self) -> Micros {
        self.to - self.from
    }

    pub fn is_empty(self) -> bool {
        self.to <= self.from
    }

    pub(crate) fn overlap(self, other: Self) -> Self {
        Self {
            from: self.from.max(other.from),
            to: self.to.min(other.to),
        }
    }
}

/// The edited video as kept source segments in order, played at `factor`, maybe backwards.
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline {
    pub segments: Vec<Span>,
    pub factor: f64,
    pub reversed: bool,
}

impl Timeline {
    fn total(&self) -> Micros {
        self.segments.iter().map(|s| s.len()).sum()
    }

    pub fn duration(&self) -> Micros {
        (self.total() as f64 / self.factor).round() as Micros
    }

    /// The source stretch shown between two moments. It may span parts that are already cut.
    /// A start that falls on a join belongs to the later segment, an end to the earlier one.
    pub fn source_span(&self, from: Micros, to: Micros) -> Span {
        let (a, b) = (self.kept_time(from), self.kept_time(to));
        Span {
            from: self.locate(a.min(b), false),
            to: self.locate(a.max(b), true),
        }
    }

    /// Where a source stretch shows, as (from, to). Equal when none of it is kept.
    pub fn view_span(&self, span: Span) -> (Micros, Micros) {
        let view = |kept: Micros| (kept as f64 / self.factor).round() as Micros;
        let (a, b) = (self.kept_before(span.from), self.kept_before(span.to));
        if self.reversed {
            (view(self.total() - b), view(self.total() - a))
        } else {
            (view(a), view(b))
        }
    }

    /// The source time shown at a moment.
    pub fn source_at(&self, view: Micros) -> Micros {
        let last = self.total().saturating_sub(1).max(0);
        self.locate(self.kept_time(view).min(last), false)
    }

    /// The moment that shows this source time, or the nearest one left if it was cut.
    /// Keep the playhead as source time and call this after every edit, so it never creeps.
    pub fn view_at(&self, source: Micros) -> Micros {
        let nearest = self
            .segments
            .iter()
            .map(|s| source.clamp(s.from, (s.to - 1).max(s.from)))
            .min_by_key(|kept| (kept - source).abs())
            .unwrap_or(0);
        let kept = self.kept_before(nearest);
        if self.reversed {
            ((self.total() - kept) as f64 / self.factor).ceil() as Micros
        } else {
            (kept as f64 / self.factor).floor() as Micros
        }
    }

    fn kept_time(&self, view: Micros) -> Micros {
        let total = self.total();
        let kept = ((view as f64 * self.factor).round() as Micros).clamp(0, total);
        if self.reversed { total - kept } else { kept }
    }

    fn kept_before(&self, source: Micros) -> Micros {
        self.segments
            .iter()
            .map(|s| (source.min(s.to) - s.from).max(0))
            .sum()
    }

    fn locate(&self, kept: Micros, as_end: bool) -> Micros {
        let mut before = 0;
        for s in &self.segments {
            let end = before + s.len();
            if kept < end || (as_end && kept == end) {
                return s.from + kept - before;
            }
            before = end;
        }
        self.segments.last().map_or(0, |s| s.to)
    }
}
