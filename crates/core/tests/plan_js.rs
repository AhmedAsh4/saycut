//! The port has to agree with the browser version it came from.

#![allow(clippy::unwrap_used, clippy::panic)]

use saycut_core::{Action, EditError, EditSpec, Edits, PastEnd, Source};
use serde_json::Value;

fn number(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn matches_the_browser_version() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/plan_js.json")).unwrap();
    assert!(cases.len() > 300);
    let mut past_end = 0;
    for case in &cases {
        let video = &case["video"];
        let source = Source {
            duration: (number(&video["duration"]) * 1e6) as i64,
            width: number(&video["width"]) as u32,
            height: number(&video["height"]) as u32,
            audio: video["audio"].as_bool().unwrap(),
        };
        let actions: Vec<Action> = case["edits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|edit| {
                Action::try_from(&serde_json::from_value::<EditSpec>(edit.clone()).unwrap())
                    .unwrap()
            })
            .collect();
        let mut edits = Edits::new(source);
        let got = edits
            .apply(&actions, PastEnd::Clamp)
            .and_then(|()| edits.output(1.0));
        if case.get("error").is_some() {
            assert!(got.is_err(), "{case}");
            continue;
        }
        let got = match got {
            Ok(got) => got,
            // The browser silently ignored a cut that starts after the end. Saycut says so instead.
            Err(EditError::PastEnd { field: "from", .. }) => {
                past_end += 1;
                continue;
            }
            Err(e) => panic!("{e} {case}"),
        };
        let segments: Vec<[f64; 2]> = edits
            .timeline()
            .segments
            .iter()
            .map(|s| [s.from as f64 / 1e6, s.to as f64 / 1e6])
            .collect();
        assert_eq!(
            serde_json::to_string(&segments).unwrap(),
            {
                let want: Vec<[f64; 2]> = serde_json::from_value(case["segments"].clone()).unwrap();
                serde_json::to_string(&want).unwrap()
            },
            "{case}"
        );
        assert!(
            (got.duration as f64 / 1e6 - number(&case["length"])).abs() < 2e-6,
            "{case}"
        );
        if let Some(size) = case["size"].as_array() {
            assert_eq!(
                [got.frame.canvas.0, got.frame.canvas.1],
                [&size[0], &size[1]].map(|v| number(v) as u32),
                "{case}"
            );
        }
        assert_eq!(
            got.bitrate.map(|b| b.video_kbps.round()),
            case["kbps"].as_f64(),
            "{case}"
        );
    }
    println!(
        "{} compared, {past_end} skipped by design",
        cases.len() - past_end
    );
    assert_eq!(past_end, 5);
}
