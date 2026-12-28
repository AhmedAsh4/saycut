//! The edit rules, as a person would meet them.

#![allow(clippy::unwrap_used, clippy::panic)]

use saycut_core::*;

const S: Micros = 1_000_000;

fn video(seconds: i64) -> Edits {
    Edits::new(Source {
        duration: seconds * S,
        width: 1920,
        height: 1080,
        audio: true,
    })
}

fn action(json: &str) -> Action {
    Action::try_from(&serde_json::from_str::<EditSpec>(json).unwrap()).unwrap()
}

fn trim(mode: &str, time: &str) -> Action {
    action(&format!(
        r#"{{"action":"trim","mode":"{mode}","time":"{time}"}}"#
    ))
}

fn keep(from: &str, to: &str) -> Action {
    action(&format!(
        r#"{{"action":"keep","from":"{from}","to":"{to}"}}"#
    ))
}

fn cut(from: &str, to: &str) -> Action {
    action(&format!(
        r#"{{"action":"cut","from":"{from}","to":"{to}"}}"#
    ))
}

const VERTICAL: Action = Action::Reframe {
    ratio: Ratio::Vertical,
    fit: Fit::Crop,
    x: 0.5,
    y: 0.5,
};
const REVERSE: Action = Action::Effect(Effect::Reverse);

fn ask(edits: &mut Edits, actions: &[Action]) {
    edits.apply(actions, PastEnd::Clamp).unwrap();
}

fn labels(edits: &Edits) -> Vec<String> {
    edits.chips().into_iter().map(|c| c.label).collect()
}

fn seconds(edits: &Edits) -> Vec<(f64, f64)> {
    edits
        .timeline()
        .segments
        .iter()
        .map(|s| (s.from as f64 / 1e6, s.to as f64 / 1e6))
        .collect()
}

#[test]
fn matches_the_design_screens() {
    let mut light = video(24);
    ask(&mut light, &[keep("0:04", "0:18")]);
    assert_eq!(labels(&light), ["Keep 0:04 to 0:18"]);
    assert_eq!(clock(light.timeline().duration()), "0:14");

    let mut dark = video(24);
    ask(
        &mut dark,
        &[
            trim("remove_start", "5s"),
            VERTICAL,
            Action::Volume { percent: 0.0 },
        ],
    );
    assert_eq!(labels(&dark), ["Cut first 5s", "Vertical", "Mute"]);
    assert_eq!(clock(dark.timeline().duration()), "0:19");
    assert_eq!(
        dark.chips().iter().map(|c| c.swappable).collect::<Vec<_>>(),
        [true, false, false]
    );
}

#[test]
fn times_are_about_the_video_as_it_is_now() {
    let mut v = video(60);
    ask(&mut v, &[trim("remove_start", "10s")]);
    ask(&mut v, &[Action::Speed { factor: 2.0 }]);
    ask(&mut v, &[cut("0:05", "0:08")]);
    assert_eq!(seconds(&v), [(10.0, 20.0), (26.0, 60.0)]);
    assert_eq!(
        labels(&v),
        ["Cut first 10s", "2x speed", "Cut 0:05 to 0:08"]
    );
}

#[test]
fn removing_a_chip_updates_labels_but_never_moves_a_cut() {
    let mut v = video(60);
    ask(&mut v, &[trim("remove_start", "10s")]);
    ask(&mut v, &[trim("remove_start", "5s")]);
    assert_eq!(labels(&v), ["Cut first 10s", "Cut first 5s"]);
    v.remove(v.chips()[0].id).unwrap();
    assert_eq!(seconds(&v), [(0.0, 10.0), (15.0, 60.0)]);
    assert_eq!(labels(&v), ["Cut 0:10 to 0:15"]);
}

#[test]
fn reversed_video_is_edited_as_seen() {
    let mut v = video(60);
    ask(&mut v, &[REVERSE]);
    ask(&mut v, &[trim("remove_start", "10s")]);
    ask(&mut v, &[keep("0:05", "0:15")]);
    assert_eq!(seconds(&v), [(35.0, 45.0)]);
    assert_eq!(
        labels(&v),
        ["Reverse", "Cut first 10s", "Keep 0:05 to 0:15"]
    );
    let t = v.timeline();
    assert!((t.source_at(0) - 45 * S).abs() <= 1);
    assert!((t.source_at(10 * S) - 35 * S).abs() <= 1);
}

#[test]
fn order_within_a_request_does_not_matter() {
    let actions = [
        cut("0:20", "0:25"),
        Action::Speed { factor: 2.0 },
        trim("remove_end", "5s"),
        trim("remove_start", "3s"),
    ];
    let mut forwards = video(60);
    let mut backwards = video(60);
    ask(&mut forwards, &actions);
    ask(
        &mut backwards,
        &actions.iter().rev().copied().collect::<Vec<_>>(),
    );
    assert_eq!(seconds(&forwards), [(3.0, 20.0), (25.0, 55.0)]);
    assert_eq!(forwards.timeline(), backwards.timeline());
}

#[test]
fn keeps_join_within_a_request_and_narrow_across_requests() {
    let mut v = video(60);
    ask(&mut v, &[keep("0:40", "0:50"), keep("0:10", "0:20")]);
    assert_eq!(seconds(&v), [(10.0, 20.0), (40.0, 50.0)]);
    ask(&mut v, &[keep("0:05", "0:15")]);
    assert_eq!(seconds(&v), [(15.0, 20.0), (40.0, 45.0)]);
}

#[test]
fn swap_flips_ranges_and_trims() {
    let mut v = video(60);
    ask(&mut v, &[keep("0:30", "0:36")]);
    let id = v.chips()[0].id;
    v.swap(id).unwrap();
    assert_eq!(
        (labels(&v), seconds(&v)),
        (
            vec!["Cut 0:30 to 0:36".into()],
            vec![(0.0, 30.0), (36.0, 60.0)]
        )
    );

    let mut t = video(60);
    ask(&mut t, &[trim("remove_start", "5s"), VERTICAL]);
    t.swap(t.chips()[0].id).unwrap();
    assert_eq!(
        (labels(&t)[0].as_str(), seconds(&t)),
        ("Keep first 5s", vec![(0.0, 5.0)])
    );
    assert_eq!(t.swap(t.chips()[1].id), Err(EditError::NoSuchEdit));
}

#[test]
fn a_chip_is_changed_in_the_terms_it_shows() {
    let mut v = video(60);
    ask(&mut v, &[trim("remove_start", "10s")]);
    ask(&mut v, &[cut("0:05", "0:08")]);
    let id = v.chips()[1].id;
    v.set(id, cut("0:20", "0:21"), PastEnd::Clamp).unwrap();
    assert_eq!(labels(&v)[1], "Cut 0:20 to 0:21");
    assert_eq!(seconds(&v), [(10.0, 30.0), (31.0, 60.0)]);
    assert_eq!(
        v.set(id, VERTICAL, PastEnd::Clamp),
        Err(EditError::NoSuchEdit)
    );
}

#[test]
fn newer_settings_replace_and_the_rest_add_up() {
    let mut v = video(60);
    ask(
        &mut v,
        &[
            Action::Speed { factor: 2.0 },
            VERTICAL,
            Action::Effect(Effect::FadeIn),
            Action::Turn(Turn::Left),
        ],
    );
    ask(
        &mut v,
        &[
            Action::Speed { factor: 0.5 },
            Action::Effect(Effect::FadeIn),
            Action::Effect(Effect::FadeOut),
            Action::Turn(Turn::Left),
        ],
    );
    assert_eq!(
        labels(&v),
        [
            "Vertical",
            "Fade in",
            "Rotate left",
            "0.5x speed",
            "Fade out",
            "Rotate left"
        ]
    );
    assert_eq!(v.output(1.0).unwrap().frame.orientation.quarter_turns, 2);
}

#[test]
fn an_edit_that_leaves_nothing_changes_nothing() {
    let mut v = video(60);
    ask(&mut v, &[keep("0:10", "0:20")]);
    let before = v.list().to_vec();
    let error = v
        .apply(
            &[Action::Volume { percent: 0.0 }, trim("remove_start", "30s")],
            PastEnd::Clamp,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Nothing would be left. The video is 0:10 long."
    );
    assert_eq!(v.list(), before);
}

#[test]
fn times_past_the_end() {
    let mut v = video(72);
    let error = v
        .apply(&[keep("0:50", "1:30")], PastEnd::Refuse)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "`to` is 1:30 but the video is 1:12 long."
    );
    ask(&mut v, &[keep("0:50", "1:30")]);
    assert_eq!(labels(&v), ["Keep 0:50 to 1:12"]);
    assert!(v.apply(&[cut("5:00", "6:00")], PastEnd::Clamp).is_err());
}

#[test]
fn undo_and_redo() {
    let mut v = video(60);
    ask(&mut v, &[VERTICAL]);
    ask(&mut v, &[Action::Speed { factor: 2.0 }]);
    v.remove(v.chips()[0].id).unwrap();
    assert!(v.undo() && v.undo());
    assert_eq!(labels(&v), ["Vertical"]);
    assert!(v.redo());
    assert_eq!(labels(&v), ["Vertical", "2x speed"]);
    ask(&mut v, &[REVERSE]);
    assert!(!v.can_redo());
    while v.undo() {}
    assert!(v.list().is_empty() && !v.can_undo());
}

#[test]
fn the_playhead_stays_or_goes_to_the_nearest_frame_left() {
    let mut v = video(60);
    ask(&mut v, &[cut("0:20", "0:30")]);
    let t = v.timeline();
    assert_eq!(t.view_at(40 * S), 30 * S);
    assert_eq!(t.source_at(t.view_at(28 * S)), 30 * S);
    assert_eq!(t.source_at(t.view_at(21 * S)), 20 * S - 1);
    assert_eq!(t.source_at(t.view_at(99 * S)), 60 * S - 1);
}

#[test]
fn turns_combine_like_real_pictures() {
    let turn = |turns: &[Turn]| turns.iter().fold(Orientation::default(), |o, t| o.then(*t));
    assert_eq!(turn(&[Turn::Left, Turn::Right]), Orientation::default());
    assert_eq!(
        turn(&[Turn::Mirror, Turn::Left, Turn::Mirror]),
        turn(&[Turn::Right])
    );
    assert_eq!(turn(&[Turn::Mirror, Turn::Mirror]), Orientation::default());
}

#[test]
fn output_shapes_and_limits() {
    let mut v = video(60);
    ask(
        &mut v,
        &[Action::Reframe {
            ratio: Ratio::Vertical,
            fit: Fit::Crop,
            x: 0.0,
            y: 0.5,
        }],
    );
    let frame = v.output(1.0).unwrap().frame;
    assert_eq!((frame.canvas, frame.crop.x), ((608, 1080), 0.0));

    let mut uhd = Edits::new(Source {
        duration: S,
        width: 3840,
        height: 2160,
        audio: true,
    });
    assert_eq!(
        uhd.output(1.0).unwrap().frame.canvas,
        (3840, 2160),
        "4K stays 4K"
    );
    ask(
        &mut uhd,
        &[Action::Reframe {
            ratio: Ratio::Vertical,
            fit: Fit::Pad,
            x: 0.5,
            y: 0.5,
        }],
    );
    let frame = uhd.output(1.0).unwrap().frame;
    assert_eq!((frame.canvas, frame.picture), ((2160, 3840), (2160, 1216)));
    uhd.undo();
    ask(&mut uhd, &[Action::Resize { height: 720 }]);
    assert_eq!(uhd.output(1.0).unwrap().frame.canvas, (1280, 720));

    assert_eq!(
        v.apply(&[Action::Export(Format::Gif)], PastEnd::Clamp),
        Err(EditError::GifTooLong)
    );
    ask(&mut v, &[Action::Export(Format::Gif), keep("0:12", "0:16")]);
    ask(&mut v, &[Action::Volume { percent: 0.0 }]);
    assert_eq!(
        v.apply(&[Action::Export(Format::Mp3)], PastEnd::Clamp),
        Err(EditError::NoSound)
    );
}

#[test]
fn an_effect_chip_cannot_become_a_duplicate() {
    let mut v = video(60);
    ask(
        &mut v,
        &[
            Action::Effect(Effect::FadeIn),
            Action::Effect(Effect::FadeOut),
        ],
    );
    let id = v.chips()[1].id;
    assert_eq!(
        v.set(id, Action::Effect(Effect::FadeIn), PastEnd::Clamp),
        Err(EditError::NoSuchEdit)
    );
    v.set(id, Action::Effect(Effect::BlackAndWhite), PastEnd::Clamp)
        .unwrap();
    assert_eq!(labels(&v), ["Fade in", "Black and white"]);
}

#[test]
fn a_chip_can_be_removed_even_if_the_export_then_needs_fixing() {
    let mut v = video(60);
    ask(&mut v, &[Action::Export(Format::Gif), keep("0:12", "0:16")]);
    v.remove(v.chips()[1].id).unwrap();
    assert_eq!(v.output(1.0), Err(EditError::GifTooLong));
}

#[test]
fn an_empty_video_does_not_panic() {
    let v = video(0);
    assert_eq!(
        (
            v.timeline().duration(),
            v.timeline().view_at(0),
            v.timeline().source_at(5)
        ),
        (0, 0, 0)
    );
}

#[test]
fn fades_go_from_nothing_to_all_and_back() {
    let source = Source {
        duration: 10_000_000,
        width: 1920,
        height: 1080,
        audio: true,
    };
    let mut edits = Edits::new(source);
    assert_eq!(edits.output(1.0).unwrap().fade(0), 1.0);
    edits
        .apply(
            &[
                Action::Effect(Effect::FadeIn),
                Action::Effect(Effect::FadeOut),
            ],
            PastEnd::Refuse,
        )
        .unwrap();
    let output = edits.output(1.0).unwrap();
    assert_eq!(output.fade(0), 0.0);
    assert_eq!(output.fade(output.fade_in / 2), 0.5);
    assert_eq!(output.fade(5_000_000), 1.0);
    assert_eq!(output.fade(output.duration - output.fade_out / 2), 0.5);
    assert_eq!(output.fade(output.duration), 0.0);
}
