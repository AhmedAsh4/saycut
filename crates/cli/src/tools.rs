//! What agents can ask for. Descriptions and schemas are sent with every conversation, so they stay short.

use crate::folders::Folders;
use crate::window;
use crate::work::{Ask, Failure, Job, Model, edited, megabytes, open, run as work, seconds};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rmcp::model::{ContentBlock, JsonObject, Tool, ToolAnnotations};
use saycut_core::{EditSpec, Edits, Micros, Timeline, clock, parse_time};
use saycut_media::stills;
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::AtomicBool;

const MOST_PICTURES: usize = 12;
const USUAL_PICTURES: usize = 4;
/// Enough for a few minutes of video. More would only fill the conversation.
const MOST_KEYFRAMES: usize = 100;
/// Times are written to a tenth of a second, so the end may be this far past the real one.
const SLACK: Micros = 50_000;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {
    path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Look {
    path: String,
    /// Up to 12 times in the input, like 12.5s or 1:30
    times: Option<Vec<String>>,
    /// Or this many frames, evenly spread. Default 4, up to 12
    count: Option<usize>,
    /// Show the frames with these edits made
    #[schemars(with = "Option<Vec<EditSpec>>")]
    edits: Option<Vec<Value>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Edit {
    path: String,
    #[schemars(with = "Option<Vec<EditSpec>>")]
    edits: Option<Vec<Value>>,
    /// Instead of edits: a few edits in plain English, like "cut the first 5 seconds and mute it"
    request: Option<String>,
    /// File or folder to save to. Default: beside the input
    output: Option<String>,
    /// Return the plan, length and estimated size without saving
    dry_run: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenInApp {
    path: String,
    /// As in `edit`
    #[schemars(with = "Option<Vec<JsonObject>>")]
    edits: Option<Vec<Value>>,
}

/// A call whose arguments have the right shape.
pub struct Call(Kind);

enum Kind {
    Inspect(Inspect),
    Look(Look),
    Edit(Edit),
    OpenInApp(OpenInApp),
}

pub fn list() -> Vec<Tool> {
    let tool = |name, about, schema, hints| Tool::new(name, about, schema).with_annotations(hints);
    let reads = || ToolAnnotations::new().read_only(true);
    vec![
        tool(
            "inspect",
            "Get a video's length, size, frame rate, codecs, rotation, sound and keyframe times.",
            schema::<Inspect>(),
            reads(),
        ),
        tool(
            "look",
            "See frames of a video as images, as it is or with edits made. Saves nothing.",
            schema::<Look>(),
            reads(),
        ),
        tool(
            "edit",
            "Edit a video and save the result as a new file. The input never changes. All times are about the \
             input, even after a cut. Cuts on keyframes keep the original quality. Files are never overwritten: \
             a taken name gets a number, so use the returned `output`.",
            schema::<Edit>(),
            ToolAnnotations::new().destructive(false),
        ),
        tool(
            "open_in_app",
            "Show a video to the user in the Saycut window, with edits made, so they can adjust and save it. \
             Saves nothing.",
            schema::<OpenInApp>(),
            ToolAnnotations::new().destructive(false),
        ),
    ]
}

/// The schema without the parts that only cost tokens.
fn schema<T: JsonSchema>() -> JsonObject {
    let mut settings = SchemaSettings::draft2020_12();
    settings.inline_subschemas = true;
    let whole = settings.into_generator().into_root_schema_for::<T>();
    match shorter(whole.to_value()) {
        Value::Object(fields) => fields,
        _ => JsonObject::new(),
    }
}

fn shorter(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let is_null = |v: &Value| v.is_null() || v == "null";
            let kept = fields.into_iter().filter_map(|(key, value)| {
                let value = match (key.as_str(), value) {
                    ("$schema" | "title" | "format" | "default", v) if !v.is_object() => {
                        return None;
                    }
                    // Optional fields are simply left out, so there is no need to say they may be null.
                    ("type" | "enum", Value::Array(mut of)) => {
                        of.retain(|v| !is_null(v));
                        match &of[..] {
                            [only] if key == "type" => only.clone(),
                            _ => Value::Array(of),
                        }
                    }
                    (_, v) => shorter(v),
                };
                Some((key, value))
            });
            Value::Object(kept.collect())
        }
        Value::Array(items) => items.into_iter().map(shorter).collect(),
        other => other,
    }
}

impl Call {
    /// `None` when there is no such tool.
    pub fn read(name: &str, arguments: Option<JsonObject>) -> Option<Result<Self, String>> {
        let given = Value::Object(arguments.unwrap_or_default());
        Some(match name {
            "inspect" => read(given).map(Kind::Inspect),
            "look" => read(given).map(Kind::Look),
            "edit" => read(given).map(Kind::Edit),
            "open_in_app" => read(given).map(Kind::OpenInApp),
            _ => return None,
        })
        .map(|kind| kind.map(Self))
    }

    /// Long work that needs the graphics card, the disk or the processor to itself. The rest answers at once.
    pub fn is_heavy(&self) -> bool {
        match &self.0 {
            Kind::Inspect(_) | Kind::OpenInApp(_) => false,
            Kind::Look(_) => true,
            Kind::Edit(edit) => edit.dry_run != Some(true) || edit.request.is_some(),
        }
    }

    pub fn run(
        self,
        folders: &Folders,
        model: &Model,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f64),
    ) -> Result<Vec<ContentBlock>, Failure> {
        match self.0 {
            Kind::Inspect(call) => inspect(&call, folders),
            Kind::Look(call) => look(call, folders, cancel),
            Kind::Edit(call) => edit(call, folders, model, cancel, progress),
            Kind::OpenInApp(call) => open_in_app(call, folders, cancel),
        }
    }
}

fn read<T: DeserializeOwned>(given: Value) -> Result<T, String> {
    serde_json::from_value(given).map_err(|why| format!("Wrong arguments: {why}."))
}

/// One at a time, so a mistake can say which edit it is in.
fn specs(edits: Vec<Value>) -> Result<Vec<EditSpec>, Failure> {
    let one = |(i, edit)| {
        serde_json::from_value(edit)
            .map_err(|why| Failure::Refused(format!("Edit {}: {why}.", i + 1)))
    };
    edits.into_iter().enumerate().map(one).collect()
}

fn text(value: &impl Serialize) -> Result<ContentBlock, Failure> {
    serde_json::to_string(value)
        .map(ContentBlock::text)
        .map_err(|why| Failure::Failed(why.to_string()))
}

#[derive(Serialize)]
struct Facts {
    /// Seconds.
    duration: f64,
    /// As shown, after the rotation.
    width: u32,
    height: u32,
    fps: f64,
    size_mb: f64,
    video_codec: &'static str,
    hdr: bool,
    /// Degrees clockwise that players turn it.
    rotation: u32,
    sound: Option<Sound>,
    keyframes: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keyframes_not_listed: Option<usize>,
}

#[derive(Serialize)]
struct Sound {
    codec: &'static str,
    channels: u32,
    sample_rate: u32,
}

fn inspect(call: &Inspect, folders: &Folders) -> Result<Vec<ContentBlock>, Failure> {
    let info = open(&folders.input(&call.path).map_err(Failure::Refused)?)?;
    let keyframes = info.keyframes()?;
    let left = keyframes.len().saturating_sub(MOST_KEYFRAMES);
    let facts = Facts {
        duration: seconds(info.duration),
        width: info.width,
        height: info.height,
        fps: (info.fps * 1000.0).round() / 1000.0,
        size_mb: megabytes(info.bytes),
        video_codec: info.video_codec,
        hdr: info.hdr,
        rotation: u32::from(info.stored.quarter_turns) * 90,
        sound: info.audio.as_ref().map(|audio| Sound {
            codec: audio.codec,
            channels: audio.channels,
            sample_rate: audio.sample_rate,
        }),
        keyframes: keyframes
            .iter()
            .take(MOST_KEYFRAMES)
            .map(|t| seconds(*t))
            .collect(),
        keyframes_not_listed: (left > 0).then_some(left),
    };
    Ok(vec![text(&facts)?])
}

fn look(call: Look, folders: &Folders, cancel: &AtomicBool) -> Result<Vec<ContentBlock>, Failure> {
    let input = folders.input(&call.path).map_err(Failure::Refused)?;
    let specs = specs(call.edits.unwrap_or_default())?;
    let info = open(&input)?;
    let edits = edited(&info, &specs)?;
    let moments = moments(call.times.as_deref(), call.count, &edits).map_err(Failure::Refused)?;
    let shown: Vec<Micros> = moments.iter().filter_map(|m| m.view).collect();
    let mut pictures = stills(&info, &edits, &shown, cancel)?.into_iter();
    let mut answer = Vec::new();
    for moment in moments {
        let at = exact(moment.source);
        let Some(view) = moment.view else {
            answer.push(ContentBlock::text(format!("{at} is cut out")));
            continue;
        };
        answer.push(ContentBlock::text(if specs.is_empty() {
            at
        } else {
            format!("{at}, at {} after the edits", exact(view))
        }));
        if let Some(picture) = pictures.next() {
            let data = BASE64_STANDARD.encode(picture);
            answer.push(ContentBlock::image(data, "image/jpeg"));
        }
    }
    Ok(answer)
}

/// The moment that shows `source`. With a change of speed, rounding can land just before it, which at the
/// edge of a cut is a frame that was removed.
fn showing(timeline: &Timeline, source: Micros) -> Micros {
    let view = timeline.view_at(source);
    match timeline.source_at(view) < source {
        false => view,
        true if timeline.reversed => (view - 1).max(0),
        true => (view + 1).min(timeline.duration() - 1),
    }
}

/// Exact enough to tell two frames apart, and written so that it can go straight into an edit.
fn exact(time: Micros) -> String {
    format!("{}s", seconds(time))
}

#[derive(Debug, PartialEq)]
struct Moment {
    /// In the input file.
    source: Micros,
    /// In the edited video. `None` when that part is cut out.
    view: Option<Micros>,
}

fn moments(
    times: Option<&[String]>,
    count: Option<usize>,
    edits: &Edits,
) -> Result<Vec<Moment>, String> {
    let timeline = edits.timeline();
    let length = edits.source().duration;
    let Some(times) = times else {
        let count = count.unwrap_or(USUAL_PICTURES);
        if !(1..=MOST_PICTURES).contains(&count) {
            return Err(format!(
                "`count` is {count} but must be from 1 to {MOST_PICTURES}."
            ));
        }
        let middle = |i: usize| {
            let view = timeline.duration() * (2 * i as i64 + 1) / (2 * count as i64);
            Moment {
                source: timeline.source_at(view),
                view: Some(view),
            }
        };
        return Ok((0..count).map(middle).collect());
    };
    if count.is_some() {
        return Err("Give `times` or `count`, not both.".into());
    }
    if times.is_empty() || times.len() > MOST_PICTURES {
        return Err(format!(
            "`times` has {} times but must have 1 to {MOST_PICTURES}.",
            times.len()
        ));
    }
    let one = |text: &String| {
        let time = parse_time(text).ok_or_else(|| {
            format!("`times` has {text:?}, which isn't a time such as 10s, 1m30s or 1:30.")
        })?;
        if time > length + SLACK {
            return Err(format!(
                "`times` has {text:?} but the video is {} long.",
                clock(length)
            ));
        }
        let source = time.min(length - 1);
        let kept = timeline
            .segments
            .iter()
            .any(|s| (s.from..s.to).contains(&source));
        Ok(Moment {
            source,
            view: kept.then(|| showing(&timeline, source)),
        })
    };
    times.iter().map(one).collect()
}

fn edit(
    call: Edit,
    folders: &Folders,
    model: &Model,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<Vec<ContentBlock>, Failure> {
    let input = folders.input(&call.path).map_err(Failure::Refused)?;
    let output = call
        .output
        .map(|text| folders.output(&text, &input))
        .transpose()
        .map_err(Failure::Refused)?;
    let ask = match (call.edits, call.request) {
        (Some(edits), None) if !edits.is_empty() => Ask::Edits(specs(edits)?),
        (None, Some(request)) => Ask::Words(request),
        _ => {
            return Err(Failure::Refused(
                "Give `edits` or `request`, one of them.".into(),
            ));
        }
    };
    let job = Job {
        input,
        ask,
        output,
        dry_run: call.dry_run == Some(true),
    };
    Ok(vec![text(&work(&job, model, cancel, progress)?)?])
}

fn open_in_app(
    call: OpenInApp,
    folders: &Folders,
    cancel: &AtomicBool,
) -> Result<Vec<ContentBlock>, Failure> {
    let input = folders.input(&call.path).map_err(Failure::Refused)?;
    let specs = specs(call.edits.unwrap_or_default())?;
    // Mistakes are found here, where the agent hears about them, and not in front of the user.
    edited(&open(&input)?, &specs)?;
    window::show(&input, &specs, cancel)?;
    Ok(vec![ContentBlock::text("It's open in Saycut.")])
}

#[cfg(test)]
mod tests {
    use super::*;
    use saycut_core::{Action, PastEnd, Source};

    #[test]
    fn everything_an_agent_reads_first_stays_small() {
        let text = serde_json::to_string(&list()).unwrap();
        // No tokenizer for every model exists here. JSON takes about 3.5 characters for each token.
        let tokens = text.len() * 2 / 7;
        println!("{} characters, about {tokens} tokens\n{text}", text.len());
        assert!(tokens < 1500, "{tokens}");
        assert!(!text.contains("null"), "{text}");
    }

    #[test]
    fn times_are_about_the_input_even_after_edits() {
        let mut edits = Edits::new(Source {
            duration: 60_000_000,
            width: 640,
            height: 360,
            audio: true,
        });
        let actions = [
            Action::Cut {
                from: 10_000_000,
                to: 20_000_000,
            },
            Action::Speed { factor: 2.0 },
        ];
        edits.apply(&actions, PastEnd::Refuse).unwrap();
        let times = ["5s", "15s", "0:30", "60s"].map(String::from);
        let got = moments(Some(&times), None, &edits).unwrap();
        let views: Vec<_> = got.iter().map(|m| m.view).collect();
        assert_eq!(
            views,
            [Some(2_500_000), None, Some(10_000_000), Some(24_999_999)]
        );
        // Faster, then also backwards: the first moment after a cut must not show what was cut.
        for reverse in [false, true] {
            let mut edits = edits.clone();
            let mut actions = vec![Action::Speed { factor: 3.0 }];
            actions.extend(reverse.then_some(Action::Effect(saycut_core::Effect::Reverse)));
            edits.apply(&actions, PastEnd::Refuse).unwrap();
            let edge = moments(Some(&["20s".into()]), None, &edits).unwrap();
            let shown = edits.timeline().source_at(edge[0].view.unwrap());
            assert!((20_000_000..20_000_010).contains(&shown), "{shown}");
        }
        let spread = moments(None, Some(2), &edits).unwrap();
        let sources: Vec<_> = spread.iter().map(|m| m.source).collect();
        assert_eq!(sources, [22_500_000, 47_500_000]);
    }

    #[test]
    fn mistakes_say_what_is_allowed() {
        let edits = Edits::new(Source {
            duration: 5_000_000,
            width: 640,
            height: 360,
            audio: true,
        });
        let ask = |times: &[&str], count| {
            let times: Vec<String> = times.iter().map(|t| t.to_string()).collect();
            let times = (!times.is_empty()).then_some(&times[..]);
            moments(times, count, &edits).unwrap_err()
        };
        assert_eq!(
            ask(&["9s"], None),
            "`times` has \"9s\" but the video is 0:05 long."
        );
        assert!(ask(&["soon"], None).contains("such as 10s"));
        assert_eq!(
            ask(&[], Some(13)),
            "`count` is 13 but must be from 1 to 12."
        );
        assert!(ask(&["1s"], Some(2)).contains("not both"));
        assert!(ask(&["1s"; 13], None).contains("1 to 12"));
        let bad = serde_json::json!({"path": "a.mp4", "tiems": []});
        let bad = Call::read("look", bad.as_object().cloned());
        assert!(
            matches!(bad, Some(Err(why)) if why.contains("`tiems`") && why.contains("`times`"))
        );
        let second = vec![
            serde_json::json!({"action": "turn", "how": "left"}),
            serde_json::json!({"action": "zoom"}),
        ];
        let why = specs(second).unwrap_err().to_string();
        assert!(
            why.starts_with("Edit 2: ") && why.contains("`trim`"),
            "{why}"
        );
        assert!(Call::read("delete", None).is_none());
    }
}
