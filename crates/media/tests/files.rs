//! Difficult files, broken files, and never losing anything.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use saycut_core::{Action, Effect, Fit, Ratio, TrimMode};
use saycut_media::{Decode, MediaError, Route, beside, export, probe};
use std::fs;
use std::sync::atomic::AtomicBool;

const SQUARE: Action = Action::Reframe {
    ratio: Ratio::Square,
    fit: Fit::Crop,
    x: 0.5,
    y: 0.5,
};

#[test]
fn every_kind_of_file_exports_both_ways() {
    for (name, size, audio) in [
        ("phone.mp4", (320, 180), true),
        ("turned.mp4", (180, 320), true),
        ("vfr.mp4", (320, 180), true),
        ("hdr.mp4", (640, 360), true),
        ("silent.mp4", (320, 180), false),
        ("mono.mp4", (320, 180), true),
        ("odd.webm", (853, 481), true),
        ("مقطع 🎬.mp4", (320, 180), true),
    ] {
        let input = video(name);
        let start = trim_start(1.0);
        for actions in [&[start][..], &[SQUARE]] {
            let out = run(&input, actions);
            assert_eq!((out.info.width, out.info.height), size, "{name}");
            assert_eq!(out.info.audio.is_some(), audio, "{name}");
            let want = out.edits.timeline().duration() as f64 / 1e6;
            let got = picture_length(&out.done.path);
            assert!(
                (got - want).abs() < 0.04,
                "{name} {:?}: {got}, wanted {want}",
                out.done.route
            );
            if audio {
                let got = length(&out.done.path, Some("a:0"));
                // Copied sound is no longer than it was.
                let there = length(&input, Some("a:0")) - (out.info.duration as f64 / 1e6 - want);
                assert!(
                    got > want.min(there) - 0.04 && got < want + 0.04,
                    "{name} {:?}: sound {got}, wanted {want}",
                    out.done.route
                );
            }
            println!("{name}: {:?} with {:?}", out.done.route, out.done.encoder);
        }
    }
}

fn trim_start(seconds: f64) -> Action {
    Action::Trim {
        mode: TrimMode::RemoveStart,
        time: (seconds * 1e6) as i64,
    }
}

#[test]
fn uneven_frame_times_are_kept() {
    let input = video("vfr.mp4");
    let out = run(&input, &[Action::Effect(Effect::BlackAndWhite)]);
    let (seen, original) = (look_at(&out.done.path), look_at(&input));
    assert_eq!(seen.frames.len(), original.frames.len());
    for (i, (a, b)) in seen.frames.iter().zip(&original.frames).enumerate() {
        assert!(
            (a.0 - b.0).abs() < 0.0005,
            "frame {i}: {} became {}",
            b.0,
            a.0
        );
        assert_eq!(seen.count(i), original.count(i));
    }
}

#[test]
fn hdr_becomes_ordinary_colour_when_encoded_and_stays_hdr_when_copied() {
    let input = video("hdr.mp4");
    assert!(probe(&input).unwrap().hdr);
    let copied = run(&input, &[trim_start(1.0)]);
    assert_eq!(copied.done.route, Route::Copy);
    assert!(probe(&copied.done.path).unwrap().hdr);
    for decode in [Decode::Hardware, Decode::Software] {
        let encoded = run_with(&input, &[trim_start(1.1)], decode);
        assert_eq!(encoded.done.route, Route::Encode);
        assert!(!probe(&encoded.done.path).unwrap().hdr);
        let seen = look_at(&encoded.done.path);
        assert_eq!(
            seen.corners(0),
            "rgby",
            "{:?} {:?}",
            seen.pixel(0, 0.05, 0.05),
            seen.pixel(0, 0.95, 0.05)
        );
        // Made from ordinary grey at 203 nits, so it should come back as nearly the same grey.
        let grey = seen.pixel(0, 0.5, 0.1);
        assert!(
            grey.iter().all(|c| c.abs_diff(128) < 14),
            "{decode:?} {grey:?}"
        );
    }
}

#[test]
fn both_decoders_give_the_same_picture() {
    let input = video("hd.mp4");
    let card = look_at(&run_with(&input, &[SQUARE], Decode::Hardware).done.path);
    let processor = look_at(&run_with(&input, &[SQUARE], Decode::Software).done.path);
    assert_eq!(card.frames.len(), processor.frames.len());
    for (a, b) in card.frames.iter().zip(&processor.frames) {
        assert!(psnr(&a.1, &b.1) > 45.0);
    }
}

#[test]
fn keyframe_times_match_ffprobe() {
    for name in ["phone.mp4", "plain.mp4", "odd.webm", "vfr.mp4"] {
        let input = video(name);
        let args = [
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,flags",
        ];
        let want: Vec<f64> = probe_text(&input, &args)
            .lines()
            .filter(|l| l.contains(",K"))
            .filter_map(|l| l.split(',').next()?.parse().ok())
            .collect();
        let got = probe(&input).unwrap().keyframes().unwrap();
        assert_eq!(got.len(), want.len(), "{name}: {got:?} {want:?}");
        for (a, b) in got.iter().zip(&want) {
            assert!(
                (*a as f64 / 1e6 - (b - want[0])).abs() < 0.0015,
                "{name}: {got:?} {want:?}"
            );
        }
    }
}

#[test]
fn two_hours_open_quickly_and_cut_near_the_end() {
    let input = video("long.mp4");
    let started = std::time::Instant::now();
    let info = probe(&input).unwrap();
    let keyframes = info.keyframes().unwrap();
    println!(
        "two hours: probe and {} keyframes in {:?}",
        keyframes.len(),
        started.elapsed()
    );
    let real = length(&input, Some("v:0"));
    assert!(
        real > 7200.0 && (info.duration as f64 / 1e6 - real).abs() < 0.01,
        "{} {real}",
        info.duration
    );
    let out = run(
        &input,
        &[Action::Keep {
            from: 7000 * SECOND + 300_000,
            to: 7004 * SECOND,
        }],
    );
    assert!((picture_length(&out.done.path) - 3.7).abs() < 0.11);
}

#[test]
fn broken_files_give_one_clear_line() {
    let folder = Folder::new();
    let write = |name: &str, bytes: &[u8]| {
        let path = folder.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let list = "#EXTM3U\n#EXTINF:4,\nhttp://127.0.0.1:9/a.ts\n";
    let sound = folder.0.join("sound.mp4");
    ffmpeg(&[
        "-i",
        video("phone.mp4").to_str().unwrap(),
        "-vn",
        "-c",
        "copy",
        sound.to_str().unwrap(),
    ]);
    let whole = fs::read(video("phone.mp4")).unwrap();
    for (path, want) in [
        (video("cut-short.mp4"), MediaError::Incomplete),
        (
            write("half.mp4", &whole[..whole.len() / 2]),
            MediaError::Unreadable,
        ),
        (write("empty.mp4", b""), MediaError::Unreadable),
        (write("text.mp4", b"not a video"), MediaError::Unreadable),
        (write("list.mp4", list.as_bytes()), MediaError::Unreadable),
        (folder.0.join("missing.mp4"), MediaError::NotFound),
        (folder.0.clone(), MediaError::NotFound),
        (sound, MediaError::NoVideo),
    ] {
        let error = probe(&path).unwrap_err();
        assert_eq!(error, want, "{}", path.display());
        assert!(!error.to_string().contains('\n'));
    }
}

#[test]
fn damage_in_the_middle_never_crashes() {
    let folder = Folder::new();
    let bytes = fs::read(video("phone.mp4")).unwrap();
    for seed in 0..12_usize {
        let mut broken = bytes.clone();
        for i in 0..40 {
            let at = (seed * 7919 + i * 104_729) % broken.len();
            broken[at] ^= (seed * 31 + i * 17 + 1) as u8;
        }
        let path = folder.0.join(format!("{seed}.mp4"));
        fs::write(&path, broken).unwrap();
        let Ok(info) = probe(&path) else { continue };
        let edits = edits(&info, &[SQUARE]);
        let to = folder.0.join(format!("{seed}-out.mp4"));
        let result = export(
            &info,
            &edits,
            &to,
            Some(&GPU),
            Decode::Hardware,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        if let Err(error) = result {
            assert!(!to.exists(), "a failed export left a file");
            println!("{seed}: {error}");
        }
    }
}

#[test]
fn nothing_is_ever_replaced_and_a_cancel_leaves_nothing() {
    let folder = Folder::new();
    let input = folder.0.join("clip.mp4");
    fs::copy(video("phone.mp4"), &input).unwrap();
    let before = fs::read(&input).unwrap();
    let info = probe(&input).unwrap();
    let edits = edits(&info, &[trim_start(1.0)]);
    let save = |to: &std::path::Path, cancel: bool| {
        export(
            &info,
            &edits,
            to,
            Some(&GPU),
            Decode::Hardware,
            &AtomicBool::new(cancel),
            &mut |_| {},
        )
    };
    let to = beside(&input, "mp4");
    let names: Vec<String> = (0..3)
        .map(|_| {
            save(&to, false)
                .unwrap()
                .path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        names,
        ["clip-saycut.mp4", "clip-saycut-2.mp4", "clip-saycut-3.mp4"]
    );
    // Asking to save over the input makes a new file too.
    assert_eq!(
        save(&input, false).unwrap().path.file_name().unwrap(),
        "clip-2.mp4"
    );
    assert!(fs::read(&input).unwrap() == before);
    let count = || fs::read_dir(&folder.0).unwrap().count();
    let files = count();
    assert_eq!(save(&to, true).unwrap_err(), MediaError::Cancelled);
    assert_eq!(count(), files);
    let nowhere = folder.0.join("no such folder").join("out.mp4");
    assert!(matches!(
        save(&nowhere, false),
        Err(MediaError::CantWrite(_))
    ));
}

#[test]
fn a_cancel_part_way_through_an_encode_leaves_nothing() {
    let info = probe(&video("hd.mp4")).unwrap();
    let edits = edits(&info, &[SQUARE]);
    let folder = Folder::new();
    let cancel = AtomicBool::new(false);
    let mut progress = |now: f64| {
        if now > 0.3 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let result = export(
        &info,
        &edits,
        &folder.0.join("out.mp4"),
        Some(&GPU),
        Decode::Hardware,
        &cancel,
        &mut progress,
    );
    assert_eq!(result.unwrap_err(), MediaError::Cancelled);
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
}

#[test]
fn a_long_gap_in_the_sound_stays_silent_and_in_step() {
    // The second half of the sound says it plays much later than it should.
    let folder = Folder::new();
    let input = folder.0.join("gap.mkv");
    ffmpeg(&[
        "-i",
        video("phone.mp4").to_str().unwrap(),
        "-c:v",
        "copy",
        "-af",
        "asetpts='PTS+gte(T,2)*100000/TB'",
        "-c:a",
        "pcm_s16le",
        input.to_str().unwrap(),
    ]);
    let out = run(
        &input,
        &[
            Action::Effect(Effect::BlackAndWhite),
            Action::Keep {
                from: 0,
                to: 4 * SECOND,
            },
        ],
    );
    let info = probe(&out.done.path).unwrap();
    assert!((info.duration - out.edits.timeline().duration()).abs() < 50_000);
    let heard = beeps(&listen(&out.done.path));
    assert!(
        heard.len() >= 4
            && heard[..4]
                .iter()
                .zip([0.0, 0.5, 1.0, 1.5])
                .all(|(a, b)| (a - b).abs() < 0.03),
        "{heard:?}"
    );
}

#[test]
fn a_picture_no_card_can_draw_is_refused() {
    let folder = Folder::new();
    let input = folder.0.join("wide.avi");
    let source = "color=c=gray:s=20000x16:r=5:d=1";
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        source,
        "-c:v",
        "mjpeg",
        "-pix_fmt",
        "yuvj420p",
        input.to_str().unwrap(),
    ]);
    assert_eq!(probe(&input).unwrap_err(), MediaError::UnknownCodec);
}

/// Every start of a file, in formats that don't say at the front that something is missing.
#[test]
fn a_missing_end_is_never_saved_as_if_it_were_whole() {
    let folder = Folder::new();
    for name in ["whole.mkv", "whole.avi", "whole.webm"] {
        let whole = folder.0.join(name);
        let source = video(if name.ends_with("webm") {
            "odd.webm"
        } else {
            "plain.mp4"
        });
        ffmpeg(&[
            "-i",
            source.to_str().unwrap(),
            "-c",
            "copy",
            whole.to_str().unwrap(),
        ]);
        assert!(probe(&whole).is_ok(), "{name}");
        let bytes = fs::read(&whole).unwrap();
        let cut = folder.0.join(format!("cut-{name}"));
        fs::write(&cut, &bytes[..bytes.len() * 4 / 10]).unwrap();
        let result = probe(&cut);
        println!("{name}: {:?}", result.as_ref().map(|i| i.duration));
        // AVI has no length of its own that could be wrong, so it opens as the shorter video it now is.
        let honest = match &result {
            Ok(info) => name == "whole.avi" && info.duration < 2 * SECOND,
            Err(error) => matches!(error, MediaError::Incomplete | MediaError::Unreadable),
        };
        assert!(honest, "{name}");
    }
}

#[test]
fn videos_that_never_say_their_length_still_open() {
    // Browsers record WebM like this, and so does anything that was cut off while recording.
    let folder = Folder::new();
    let input = folder.0.join("recorded.webm");
    let source = video("odd.webm");
    ffmpeg(&[
        "-i",
        source.to_str().unwrap(),
        "-c",
        "copy",
        "-live",
        "1",
        "-f",
        "webm",
        input.to_str().unwrap(),
    ]);
    let info = probe(&input).unwrap();
    assert!(
        (info.duration - 2 * SECOND).abs() < 40_000,
        "{}",
        info.duration
    );
    let out = run(&input, &[SQUARE]);
    assert!((picture_length(&out.done.path) - 2.0).abs() < 0.04);
}

#[test]
fn a_transport_stream_opens_and_exports() {
    let folder = Folder::new();
    let input = folder.0.join("tv.ts");
    ffmpeg(&[
        "-i",
        video("phone.mp4").to_str().unwrap(),
        "-c",
        "copy",
        input.to_str().unwrap(),
    ]);
    for actions in [vec![trim_start(1.0)], vec![SQUARE]] {
        let out = run(&input, &actions);
        let want = out.edits.timeline().duration() as f64 / 1e6;
        println!("ts: {:?}", out.done.route);
        assert!((picture_length(&out.done.path) - want).abs() < 0.05);
        let heard = beeps(&listen(&out.done.path));
        let all = heard.len() as f64 == want * 2.0;
        assert!(all && (heard[0] - 0.005).abs() < 0.02, "{heard:?}");
        let seen = look_at(&out.done.path);
        let gaps: Vec<_> = seen
            .frames
            .windows(2)
            .filter(|w| w[1].0 - w[0].0 > 0.05)
            .map(|w| (w[0].0, w[1].0))
            .collect();
        assert!(gaps.is_empty(), "{gaps:?} of {}", seen.frames.len());
    }
}
