//! Whatever anyone does, in any order, the edit list stays sound.

#![allow(clippy::unwrap_used, clippy::panic)]

use proptest::prelude::*;
use saycut_core::*;

const LENGTH: Micros = 60_000_000;

#[derive(Debug, Clone)]
enum Step {
    Ask(Vec<Action>),
    Remove(usize),
    Swap(usize),
    Undo,
    Redo,
}

fn action() -> impl Strategy<Value = Action> {
    let time = 0..LENGTH + 5_000_000;
    let mode = prop::sample::select(vec![
        TrimMode::RemoveStart,
        TrimMode::RemoveEnd,
        TrimMode::KeepStart,
        TrimMode::KeepEnd,
    ]);
    prop_oneof![
        3 => (mode, 0..LENGTH / 3).prop_map(|(mode, time)| Action::Trim { mode, time }),
        2 => (time.clone(), 1..LENGTH).prop_map(|(from, len)| Action::Keep { from, to: from + len }),
        3 => (time, 1..LENGTH / 4).prop_map(|(from, len)| Action::Cut { from, to: from + len }),
        2 => (1..100u32).prop_map(|f| Action::Speed { factor: f64::from(f) / 10.0 }),
        1 => Just(Action::Effect(Effect::Reverse)),
        1 => Just(Action::Turn(Turn::Left)),
        1 => Just(Action::Volume { percent: 0.0 }),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        5 => prop::collection::vec(action(), 1..4).prop_map(Step::Ask),
        2 => (0..8usize).prop_map(Step::Remove),
        2 => (0..8usize).prop_map(Step::Swap),
        1 => Just(Step::Undo),
        1 => Just(Step::Redo),
    ]
}

fn spans(edits: &Edits) -> Vec<(EditId, Span)> {
    edits
        .list()
        .iter()
        .filter_map(|e| match e.kind {
            EditKind::Range { span, .. } => Some((e.id, span)),
            _ => None,
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn the_edit_list_stays_sound(steps in prop::collection::vec(step(), 1..12), moment in 0..LENGTH) {
        let mut edits = Edits::new(Source { duration: LENGTH, width: 1920, height: 1080, audio: true });
        for step in steps {
            let before = edits.clone();
            let id = |i: usize| before.list().get(i).map_or(u32::MAX, |e| e.id);
            let changed = match &step {
                Step::Ask(actions) => edits.apply(actions, PastEnd::Clamp).is_ok(),
                Step::Remove(i) => edits.remove(id(*i)).is_ok(),
                Step::Swap(i) => edits.swap(id(*i)).is_ok(),
                Step::Undo => edits.undo(),
                Step::Redo => edits.redo(),
            };
            if !changed {
                prop_assert_eq!(edits.list(), before.list());
            }

            // Kept pieces are in order, apart, not empty, and inside the video.
            let timeline = edits.timeline();
            prop_assert!(!timeline.segments.is_empty());
            prop_assert!(timeline.segments.iter().all(|s| s.from >= 0 && s.from < s.to && s.to <= LENGTH));
            prop_assert!(timeline.segments.windows(2).all(|w| w[0].to <= w[1].from));

            // An edit that is still there means exactly what it meant before.
            if !matches!(step, Step::Undo | Step::Redo) {
                let old = spans(&before);
                for (id, span) in spans(&edits) {
                    if let Some((_, was)) = old.iter().find(|(i, _)| *i == id) {
                        prop_assert_eq!(span, *was);
                    }
                }
            }

            // Every moment shows a kept frame, and going there and back lands within a rounding step.
            let shown = timeline.source_at(moment.min(timeline.duration()));
            prop_assert!(timeline.segments.iter().any(|s| (s.from..s.to).contains(&shown)));
            let again = timeline.source_at(timeline.view_at(shown));
            prop_assert!((again - shown).abs() <= timeline.factor.ceil() as i64 + 1
                || timeline.segments.iter().any(|s| (s.from..s.to).contains(&shown)
                    && [s.from, s.to - 1, s.to].contains(&again)), "{shown} {again}");

            prop_assert_eq!(edits.chips().len(), edits.list().len());
        }
    }

    #[test]
    fn hostile_text_never_panics(text in "(<start_function_call>call:|<end_function_call>|<escape>|[a-z_]{1,8}|[{}:,.0-9é٣-]|trim|mode|time){0,30}") {
        for spec in understand(&text).edits {
            prop_assert!(Action::try_from(&spec).is_ok());
        }
        let _ = parse_time(&text);
    }
}
