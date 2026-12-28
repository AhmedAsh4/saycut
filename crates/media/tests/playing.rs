//! Playing from the middle must give exactly what playing from the start gives there.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use saycut_core::{Action, Effect, Micros};
use saycut_media::{Decode, EditedAudio, EditedFrames, VideoReader, probe};

const RATE: u32 = 48_000;

fn cases() -> Vec<Vec<Action>> {
    let cut = Action::Cut {
        from: SECOND,
        to: SECOND * 3 / 2,
    };
    let (speed, reverse) = (
        Action::Speed { factor: 2.0 },
        Action::Effect(Effect::Reverse),
    );
    vec![
        vec![],
        vec![cut],
        vec![cut, speed],
        vec![cut, reverse],
        vec![cut, reverse, speed],
    ]
}

#[test]
fn frames_from_the_middle_are_the_same_frames() {
    let info = probe(&video("phone.mp4")).unwrap();
    for actions in cases() {
        let timeline = edits(&info, &actions).timeline();
        let list = |from: Micros| -> Vec<(Micros, Micros, Micros)> {
            let reader = VideoReader::open(&info, Decode::Software).unwrap();
            let mut frames = EditedFrames::new(reader, &timeline, from);
            let mut all = Vec::new();
            while let Some(shot) = frames.next(from).unwrap() {
                all.push((shot.at, shot.until, shot.frame.time));
            }
            all
        };
        let whole = list(0);
        let length = timeline.duration();
        for from in [0, length / 7, length / 2, length - 50_000] {
            let want: Vec<_> = whole.iter().filter(|s| s.1 > from).copied().collect();
            let got = list(from);
            assert_eq!(got.len(), want.len(), "{actions:?} from {from}");
            for (i, (got, want)) in got.iter().zip(&want).enumerate() {
                assert_eq!(got.2, want.2, "{actions:?} from {from}, frame {i}");
                // The first one may be cut short at the start. The rest are exact but for rounding.
                let near = |a: Micros, b: Micros| (a - b).abs() <= 2;
                assert!((i == 0 || near(got.0, want.0)) && near(got.1, want.1));
            }
        }
    }
}

#[test]
fn sound_from_the_middle_is_the_same_sound() {
    let info = probe(&video("phone.mp4")).unwrap();
    for actions in cases() {
        let edits = edits(&info, &actions);
        let (timeline, output) = (edits.timeline(), edits.output(1.0).unwrap());
        let hear = |from: Micros| {
            let mut sound = EditedAudio::play(&info, &timeline, output, from, RATE)
                .unwrap()
                .unwrap();
            let mut all = Vec::new();
            while let Some(block) = sound.next().unwrap() {
                all.extend(block.chunks_exact(sound.channels()).map(|s| s[0]));
            }
            all
        };
        let whole = hear(0);
        for from in [timeline.duration() / 5, timeline.duration() / 2] {
            let skipped = (from as f64 * f64::from(RATE) / 1e6) as usize;
            let part = hear(from);
            assert_eq!(part.len(), whole.len() - skipped, "{actions:?}");
            if timeline.factor == 1.0 {
                // The decoder needs a moment to settle after a jump.
                let off = part[2000..]
                    .iter()
                    .zip(&whole[skipped + 2000..])
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(off < 0.01, "{actions:?} is {off} off");
            } else {
                let (part, whole) = (beeps(&part), beeps(&whole[skipped..]));
                for at in part.iter().filter(|at| **at > 0.1) {
                    let near = whole.iter().map(|b| (b - at).abs()).fold(1.0, f64::min);
                    assert!(near < 0.02, "{actions:?}: a beep at {at} is {near} off");
                }
            }
        }
    }
}

#[test]
fn a_silent_video_has_nothing_to_play() {
    let info = probe(&video("silent.mp4")).unwrap();
    let edits = edits(&info, &[]);
    let output = edits.output(1.0).unwrap();
    let sound = EditedAudio::play(&info, &edits.timeline(), output, 0, RATE).unwrap();
    assert!(sound.is_none());
}
