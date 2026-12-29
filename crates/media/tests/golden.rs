//! One export for every edit, checked by a different FFmpeg: length, size, way up, sound and exact frames.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use saycut_core::{Action, Effect, Fit, Format, Micros, Ratio, TrimMode, Turn};
use saycut_media::{Decode, Route, VideoReader, look};
use saycut_render::{Renderer, TargetKind};

const FRAME: f64 = 1.0 / 30.0;
const BEEP: Micros = 10_000;

/// Picture, sound and file are as long as the edits say, and each frame is the right one for its moment.
fn check_length(out: &Exported) {
    let want = out.edits.timeline().duration() as f64 / 1e6;
    let video = picture_length(&out.done.path);
    assert!(
        (video - want).abs() < FRAME,
        "picture is {video}, wanted {want}"
    );
    if out.edits.output(1.0).unwrap().audio {
        let audio = length(&out.done.path, Some("a:0"));
        assert!(
            (audio - want).abs() < 0.03,
            "sound is {audio}, wanted {want}"
        );
    } else {
        assert_eq!(
            probe_text(
                &out.done.path,
                &["-select_streams", "a", "-show_entries", "stream=index"]
            ),
            ""
        );
    }
}

fn check_frames(out: &Exported, seen: &Seen, rate: f64) {
    let timeline = out.edits.timeline();
    for (i, (time, _)) in seen.frames.iter().enumerate() {
        let source = timeline
            .source_at((time * 1e6).round() as Micros + if timeline.reversed { 1500 } else { 500 });
        let want = ((source as f64 / 1e6 + 0.0005) * rate).floor() as usize;
        assert_eq!(seen.count(i), want, "frame {i} at {time}");
    }
}

/// Beeps are every half second of the source. Returns the worst distance from where one should be.
fn drift(out: &Exported) -> f64 {
    let timeline = out.edits.timeline();
    let heard = beeps(&listen(&out.done.path));
    let mut worst: f64 = 0.0;
    let mut checked = 0;
    for beep in 0..(out.info.duration / 500_000) {
        let source = beep * 500_000;
        let whole = |s: &saycut_core::Span| s.from <= source && source + 20_000 <= s.to;
        if !timeline.segments.iter().any(whole) {
            continue;
        }
        let want = timeline.view_at(source + BEEP / 2) as f64 / 1e6;
        let near = heard
            .iter()
            .map(|t| (t - want).abs())
            .fold(f64::MAX, f64::min);
        worst = worst.max(near);
        checked += 1;
    }
    assert!(checked > 2, "only {checked} beeps left to check");
    worst
}

fn seconds(time: f64) -> Micros {
    (time * 1e6) as Micros
}

fn cut(from: f64, to: f64) -> Action {
    Action::Cut {
        from: seconds(from),
        to: seconds(to),
    }
}

fn trim(mode: TrimMode, time: f64) -> Action {
    Action::Trim {
        mode,
        time: seconds(time),
    }
}

fn reframe(ratio: Ratio, fit: Fit) -> Action {
    Action::Reframe {
        ratio,
        fit,
        x: 0.5,
        y: 0.5,
    }
}

#[test]
fn a_cut_on_a_keyframe_copies_every_packet() {
    let input = video("phone.mp4");
    let out = run(&input, &[trim(TrimMode::RemoveStart, 1.0)]);
    assert_eq!((out.done.route, out.done.encoder), (Route::Copy, None));
    check_length(&out);
    let (seen, original) = (look_at(&out.done.path), look_at(&input));
    assert_eq!(seen.frames.len(), 90);
    for (i, (_, pixels)) in seen.frames.iter().enumerate() {
        assert!(
            *pixels == original.frames[i + 30].1,
            "frame {i} isn't the original"
        );
    }
    check_frames(&out, &seen, 30.0);
    assert!(drift(&out) < 0.005, "drift {}", drift(&out));
}

#[test]
fn cuts_that_all_land_on_keyframes_copy_and_join() {
    let out = run(&video("phone.mp4"), &[cut(1.0, 2.0)]);
    assert_eq!(out.done.route, Route::Copy);
    check_length(&out);
    let seen = look_at(&out.done.path);
    assert_eq!(seen.frames.len(), 90);
    check_frames(&out, &seen, 30.0);
    assert!(drift(&out) < 0.005, "drift {}", drift(&out));
}

#[test]
fn the_end_can_be_cut_anywhere_without_b_frames() {
    let out = run(&video("plain.mp4"), &[trim(TrimMode::RemoveEnd, 1.3)]);
    assert_eq!(out.done.route, Route::Copy);
    check_length(&out);
    check_frames(&out, &look_at(&out.done.path), 30.0);
}

#[test]
fn a_cut_between_keyframes_encodes_when_the_original_cannot_be_matched() {
    let out = run(&video("phone.mp4"), &[cut(1.4, 2.7)]);
    assert_eq!(out.done.route, Route::Encode);
    check_length(&out);
    check_frames(&out, &look_at(&out.done.path), 30.0);
    assert!(drift(&out) < 0.005, "drift {}", drift(&out));
}

#[test]
fn a_smart_cut_encodes_only_the_edges() {
    // Our own export is something our encoder can match.
    let ours = run(
        &video("phone.mp4"),
        &[Action::Effect(Effect::BlackAndWhite)],
    );
    let out = run(&ours.done.path, &[trim(TrimMode::RemoveStart, 0.5)]);
    assert_eq!(out.done.route, Route::SmartCut);
    check_length(&out);
    let (seen, original) = (look_at(&out.done.path), look_at(&ours.done.path));
    check_frames(&out, &seen, 30.0);
    let same = seen
        .frames
        .iter()
        .zip(&original.frames[15..])
        .filter(|(a, b)| a.1 == b.1)
        .count();
    assert!(same >= 60, "only {same} frames are the originals");
    for (a, b) in seen.frames.iter().zip(&original.frames[15..]) {
        assert!(psnr(&a.1, &b.1) > 35.0);
    }
}

#[test]
fn every_turn_ends_the_right_way_up() {
    let input = video("phone.mp4");
    for (turn, corners, size) in [
        (Turn::Right, "bryg", (180, 320)),
        (Turn::Left, "gyrb", (180, 320)),
        (Turn::UpsideDown, "ybgr", (320, 180)),
        (Turn::Mirror, "gryb", (320, 180)),
    ] {
        let out = run(&input, &[Action::Turn(turn)]);
        let seen = look_at(&out.done.path);
        assert_eq!(seen.corners(0), corners, "{turn:?}");
        assert_eq!((seen.width, seen.height), size);
        assert_eq!(out.done.size, Some((size.0 as u32, size.1 as u32)));
        check_length(&out);
    }
}

#[test]
fn a_turn_stored_by_a_phone_survives_copying_and_encoding() {
    let input = video("turned.mp4");
    let original = look_at(&input);
    assert_eq!((original.width, original.height), (180, 320));
    let copied = run(&input, &[trim(TrimMode::RemoveStart, 1.0)]);
    assert_eq!(copied.done.route, Route::Copy);
    let encoded = run(&input, &[trim(TrimMode::RemoveStart, 1.1)]);
    assert_eq!(encoded.done.route, Route::Encode);
    for out in [copied, encoded] {
        let seen = look_at(&out.done.path);
        assert_eq!((seen.width, seen.height), (180, 320));
        assert_eq!(seen.corners(0), original.corners(0));
        assert_eq!((out.info.width, out.info.height), (180, 320));
    }
}

#[test]
fn shapes_crop_or_add_bars() {
    let input = video("phone.mp4");
    let cropped = run(&input, &[reframe(Ratio::Square, Fit::Crop)]);
    let seen = look_at(&cropped.done.path);
    assert_eq!((seen.width, seen.height), (180, 180));
    // The middle 180 of 320 starts at 70, so 10 of the red corner's 80 columns are left.
    assert_eq!(seen.corners(0), "rgby");
    assert!(seen.pixel(0, 0.1, 0.05)[2] > 90, "red reaches too far in");
    let padded = run(&input, &[reframe(Ratio::Square, Fit::Pad)]);
    let seen = look_at(&padded.done.path);
    assert_eq!((seen.width, seen.height), (320, 320));
    assert_eq!(seen.corners(0), "----");
    let [r, g, b] = seen.pixel(0, 0.05, 0.25);
    assert!(
        r > 180 && g < 60 && b < 60,
        "the picture should start under the bar"
    );
    check_length(&padded);
}

#[test]
fn sizes_shrink_and_never_grow() {
    let input = video("hd.mp4");
    let small = run(&input, &[Action::Resize { height: 360 }]);
    let seen = look_at(&small.done.path);
    assert_eq!((seen.width, seen.height), (640, 360));
    assert_eq!(seen.corners(0), "rgby");
    check_frames(&small, &seen, 30.0);
    let same = run(&input, &[Action::Resize { height: 1080 }]);
    assert_eq!(same.done.size, Some((1280, 720)));
}

#[test]
fn speed_changes_picture_and_sound_together() {
    let input = video("phone.mp4");
    let fast = run(&input, &[Action::Speed { factor: 2.0 }]);
    check_length(&fast);
    let seen = look_at(&fast.done.path);
    // Twice as fast isn't twice the frame rate.
    assert_eq!(seen.frames.len(), 60);
    check_frames(&fast, &seen, 30.0);
    assert!(drift(&fast) < 0.02, "drift {}", drift(&fast));
    let slow = run(&input, &[Action::Speed { factor: 0.5 }]);
    check_length(&slow);
    let seen = look_at(&slow.done.path);
    assert_eq!(seen.frames.len(), 120);
    check_frames(&slow, &seen, 30.0);
    assert!(drift(&slow) < 0.02, "drift {}", drift(&slow));
}

#[test]
fn volume_changes_the_sound_and_leaves_the_picture_alone() {
    let input = video("phone.mp4");
    let loudest = |path: &std::path::Path| listen(path).iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    let before = loudest(&input);
    let quiet = run(&input, &[Action::Volume { percent: 50.0 }]);
    assert_eq!(quiet.done.route, Route::Copy);
    let ratio = loudest(&quiet.done.path) / before;
    assert!((ratio - 0.5).abs() < 0.05, "{ratio}");
    let muted = run(&input, &[Action::Volume { percent: 0.0 }]);
    assert_eq!(muted.done.route, Route::Copy);
    check_length(&muted);
}

#[test]
fn black_and_white_has_no_colour() {
    let out = run(
        &video("phone.mp4"),
        &[Action::Effect(Effect::BlackAndWhite)],
    );
    let seen = look_at(&out.done.path);
    for corner in [(0.05, 0.05), (0.95, 0.05), (0.05, 0.95), (0.95, 0.95)] {
        let [r, g, b] = seen.pixel(10, corner.0, corner.1);
        assert!(r.abs_diff(g) < 4 && g.abs_diff(b) < 4, "{:?}", [r, g, b]);
    }
    check_frames(&out, &seen, 30.0);
}

#[test]
fn reverse_plays_every_frame_backwards() {
    let out = run(
        &video("phone.mp4"),
        &[Action::Effect(Effect::Reverse), cut(0.5, 1.2)],
    );
    check_length(&out);
    let seen = look_at(&out.done.path);
    assert_eq!(seen.frames.len(), 99);
    check_frames(&out, &seen, 30.0);
    let heard = beeps(&listen(&out.done.path));
    for source in [3.5, 3.0, 2.5, 2.0, 1.5] {
        let want = 4.0 - source - 0.005;
        assert!(
            heard.iter().any(|t| (t - want).abs() < 0.005),
            "{source} not heard at {want}: {heard:?}"
        );
    }
}

#[test]
fn fades_start_and_end_black_and_silent() {
    let out = run(
        &video("phone.mp4"),
        &[
            Action::Effect(Effect::FadeIn),
            Action::Effect(Effect::FadeOut),
        ],
    );
    let seen = look_at(&out.done.path);
    let grey = |frame: usize| f64::from(seen.pixel(frame, 0.5, 0.1)[0]);
    assert!(
        grey(0) < 3.0 && grey(119) < 8.0,
        "{} {}",
        grey(0),
        grey(119)
    );
    assert!(
        (grey(15) / grey(60) - 0.5).abs() < 0.03,
        "{} {}",
        grey(15),
        grey(60)
    );
    let samples = listen(&out.done.path);
    let peak = |at: f64| {
        samples[(at * 48000.0) as usize..][..960]
            .iter()
            .fold(0.0_f32, |m, s| m.max(s.abs()))
    };
    assert!(
        (peak(0.5) / peak(2.0) - 0.5).abs() < 0.06,
        "{} {}",
        peak(0.5),
        peak(2.0)
    );
    check_length(&out);
}

#[test]
fn a_size_limit_is_met() {
    for mb in [0.3, 0.12] {
        let out = run(&video("hd.mp4"), &[Action::Compress { mb }]);
        assert_eq!(out.done.missed_limit, None);
        assert!(
            out.done.bytes as f64 <= mb * 1_048_576.0,
            "{} for {mb} MB",
            out.done.bytes
        );
        if out.done.route == Route::Encode {
            assert!(
                out.done.bytes as f64 > mb * 1_048_576.0 * 0.3,
                "{} wastes {mb} MB",
                out.done.bytes
            );
        }
        check_length(&out);
    }
}

#[test]
fn a_gif_has_the_right_length_size_and_frames() {
    let out = run(&video("hd.mp4"), &[Action::Export(Format::Gif)]);
    assert_eq!(out.done.path.extension().unwrap(), "gif");
    let seen = look_at(&out.done.path);
    assert_eq!((seen.width, seen.height), (640, 360));
    assert_eq!(seen.frames.len(), 24);
    assert_eq!(seen.corners(0), "rgby");
    assert!((length(&out.done.path, None) - 2.0).abs() < 0.03);
    for (i, (time, _)) in seen.frames.iter().enumerate() {
        let count = seen.count(i) as f64;
        assert!(
            (count - time * 30.0).abs() <= 1.5,
            "frame {i} at {time} shows {count}"
        );
    }
}

#[test]
fn an_mp3_has_the_edited_sound() {
    let out = run(
        &video("phone.mp4"),
        &[Action::Export(Format::Mp3), cut(0.75, 1.75)],
    );
    assert_eq!((out.done.route, out.done.size), (Route::SoundOnly, None));
    assert_eq!(out.done.path.extension().unwrap(), "mp3");
    assert!(
        (length(&out.done.path, None) - 3.0).abs() < 0.06,
        "{}",
        length(&out.done.path, None)
    );
    assert!(drift(&out) < 0.02, "drift {}", drift(&out));
}

#[test]
fn ten_cuts_and_a_speed_change_stay_in_step() {
    let mut actions: Vec<Action> = (0..10)
        .map(|i| cut(0.13 + 0.37 * f64::from(i), 0.21 + 0.37 * f64::from(i)))
        .collect();
    actions.push(Action::Speed { factor: 1.25 });
    let out = run(&video("phone.mp4"), &actions);
    assert_eq!(out.edits.timeline().segments.len(), 11);
    check_length(&out);
    check_frames(&out, &look_at(&out.done.path), 30.0);
    let drift = drift(&out);
    println!("drift after 10 cuts and 1.25x: {:.1} ms", drift * 1000.0);
    assert!(drift < 0.02, "drift {drift}");
}

#[test]
fn the_preview_matches_the_export() {
    let input = video("hd.mp4");
    let all = [
        cut(0.4, 0.9),
        Action::Speed { factor: 1.5 },
        reframe(Ratio::Portrait, Fit::Pad),
        Action::Turn(Turn::Mirror),
        Action::Effect(Effect::FadeIn),
    ];
    for (name, actions) in [
        ("phone", &all[..]),
        ("size", &[Action::Resize { height: 480 }]),
        ("crop", &[reframe(Ratio::Vertical, Fit::Crop)]),
    ] {
        let out = run(&input, actions);
        let seen = look_at(&out.done.path);
        let (output, timeline) = (out.edits.output(1.0).unwrap(), out.edits.timeline());
        let mut renderer = Renderer::new(&GPU);
        let mut reader = VideoReader::open(&out.info, Decode::Hardware).unwrap();
        for i in [0, seen.frames.len() / 3, seen.frames.len() - 1] {
            let at = (seen.frames[i].0 * 1e6).round() as Micros;
            let frame = reader.at(timeline.source_at(at + 500)).unwrap().unwrap();
            renderer
                .upload(&frame.planes(out.info.stored).unwrap())
                .unwrap();
            let mut target = renderer.target(TargetKind::Rgba, output.frame.canvas);
            renderer.draw(&look(&output, at), &mut target).unwrap();
            let row = seen.width * 4;
            let shown = renderer
                .read(&mut target, |planes| {
                    let rows = planes[0].0.chunks(planes[0].1);
                    rows.flat_map(|r| r[..row].chunks(4).flat_map(|p| p[..3].to_vec()))
                        .collect::<Vec<u8>>()
                })
                .unwrap()
                .unwrap();
            let db = psnr(&shown, &seen.frames[i].1);
            println!("{name} frame {i}: {db:.1} dB");
            assert!(db > 32.0, "{name} frame {i}: {db}");
        }
    }
}

#[test]
fn sound_keeps_up_at_every_speed() {
    let input = video("phone.mp4");
    for factor in [0.25, 0.5, 0.75, 1.25, 1.5, 2.0, 3.0, 4.0] {
        let out = run(&input, &[Action::Speed { factor }]);
        let drift = drift(&out);
        println!("{factor}x: worst {:.1} ms", drift * 1000.0);
        assert!(drift < 0.02, "{factor}x drift {drift}");
        check_length(&out);
    }
}

#[test]
fn frames_around_an_open_keyframe_are_never_lost() {
    let input = video("open.mp4");
    for actions in [
        vec![trim(TrimMode::RemoveEnd, 1.43)],
        vec![cut(1.0, 2.0)],
        vec![cut(0.7, 2.2)],
    ] {
        let out = run(&input, &actions);
        check_length(&out);
        let seen = look_at(&out.done.path);
        assert_eq!(
            seen.frames.len() as i64,
            (out.edits.timeline().duration() * 30 + 999_999) / 1_000_000
        );
        check_frames(&out, &seen, 30.0);
    }
}

#[test]
fn a_smart_cut_joins_several_pieces() {
    let ours = run(
        &video("phone.mp4"),
        &[Action::Effect(Effect::BlackAndWhite)],
    );
    let out = run(&ours.done.path, &[cut(0.5, 0.7), cut(2.5, 2.8)]);
    println!("several pieces: {:?}", out.done.route);
    check_length(&out);
    check_frames(&out, &look_at(&out.done.path), 30.0);
}

#[test]
fn a_copy_that_comes_out_too_big_is_encoded_instead() {
    // The limit is just above the original, so copying looks right until the result is weighed.
    let input = video("silent.mp4");
    let bytes = std::fs::metadata(&input).unwrap().len() as f64;
    let mb = (bytes + 1.0) / 1_048_576.0;
    let out = run(&input, &[Action::Compress { mb }]);
    println!("{:?}: {} of {bytes} bytes", out.done.route, out.done.bytes);
    assert_eq!(out.done.missed_limit, None);
    let mp3 = run(
        &video("phone.mp4"),
        &[Action::Export(Format::Mp3), Action::Compress { mb: 0.04 }],
    );
    println!("mp3: {} bytes", mp3.done.bytes);
    assert_eq!(mp3.done.missed_limit, None);
    assert!(mp3.done.bytes <= 41_943);
    let gif = run(
        &video("hd.mp4"),
        &[Action::Export(Format::Gif), Action::Compress { mb: 0.001 }],
    );
    assert_eq!(gif.done.missed_limit, Some(1048));
}
