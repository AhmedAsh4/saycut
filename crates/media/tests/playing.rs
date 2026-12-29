//! Playing from the middle must give exactly what playing from the start gives there.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use saycut_core::{Action, Effect, Micros};
use saycut_media::{Decode, EditedAudio, EditedFrames, Info, VideoFrame, VideoReader, probe};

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

fn same(info: &Info, a: &VideoFrame, b: &VideoFrame) -> bool {
    let (a, b) = (a.planes(info.stored), b.planes(info.stored));
    let pairs = a.unwrap().planes.into_iter().zip(b.unwrap().planes);
    pairs
        .flat_map(|(a, b)| a.zip(b))
        .all(|(a, b)| a.data == b.data)
}

/// Jumping leaves out frames it doesn't need. In `uneven.mp4` some of those stay up long enough to be needed.
#[test]
fn a_jump_lands_on_the_same_picture_as_playing_there() {
    for name in ["phone.mp4", "open.mp4", "odd.webm", "hdr.mp4", "uneven.mp4"] {
        let info = probe(&video(name)).unwrap();
        let mut slow = VideoReader::open(&info, Decode::Software).unwrap();
        let mut jump = VideoReader::open(&info, Decode::Software).unwrap();
        let mut step = VideoReader::open(&info, Decode::Software).unwrap();
        let mut count = 0;
        let mut next = slow.next().unwrap();
        while let Some(want) = next {
            let want = slow.download(want).unwrap();
            next = slow.next().unwrap();
            let last = next.as_ref().map_or(want.time, |n| n.time - 5_000);
            for time in [want.time + 5_000, last] {
                // Forgets the frame it had ready, so this one starts at a keyframe. The other only moves on a little.
                jump.seek(0).unwrap();
                for reader in [&mut jump, &mut step] {
                    let got = reader.at(time).unwrap().unwrap();
                    assert_eq!(got.time, want.time, "{name} at {time}");
                    assert!(same(&info, &got, &want), "{name} at {time}");
                }
            }
            count += 1;
        }
        assert!(count > 20, "{name} has {count} frames");
    }
}

#[test]
fn small_pictures_show_the_keyframe_itself() {
    for name in ["phone.mp4", "open.mp4", "odd.webm", "hdr.mp4"] {
        let info = probe(&video(name)).unwrap();
        let mut quick = VideoReader::open(&info, Decode::Software).unwrap();
        let mut slim = VideoReader::open(&info, Decode::Slim).unwrap();
        let mut exact = VideoReader::open(&info, Decode::Software).unwrap();
        // Backwards, so that every one needs a real jump after the decoder was told it had reached the end.
        for time in info.keyframes().unwrap().into_iter().rev() {
            let got = quick.keyframe(time + 10_000).unwrap().unwrap();
            let small = slim.keyframe(time + 10_000).unwrap().unwrap();
            assert!(
                small.time == got.time && same(&info, &small, &got),
                "{name} at {time}, one thread"
            );
            // In `open.mp4` the index is a frame early for one of them, so the one before it is the right answer.
            assert!(got.time == time || name == "open.mp4" && got.time < time);
            let want = exact.at(got.time).unwrap().unwrap();
            assert_eq!(got.time, want.time, "{name} at {time}");
            assert!(same(&info, &got, &want), "{name} at {time}");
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
