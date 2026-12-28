//! Scores the model on requests with known answers, with and without the grammar.

use crate::Outcome;
use crate::work::Model;
use saycut_brain::{BrainError, Session, default_threads};
use saycut_core::{Action, EditSpec, Edits, PastEnd, Source, Understood};
use serde_json::Value;
use std::error::Error;
use std::time::{Duration, Instant};

/// What the published GGUF scores on its own test set: 95 of 101.
const PASS: (usize, usize) = (95, 101);

struct Case {
    text: String,
    want: Understood,
}

pub fn run(path: &str, threads: Option<&str>) -> Outcome {
    let threads = threads.map_or(Ok(default_threads()), str::parse)?;
    let cases = read(path)?;
    let started = Instant::now();
    let brain = Model::default().load()?;
    let mut session = brain.session(threads)?;
    session.ask("mute it")?;
    println!(
        "model ready in {} ms, {threads} threads",
        started.elapsed().as_millis()
    );

    let right = report(&mut session, &cases, "with grammar")?;
    session.constrained = false;
    report(&mut session, &cases, "without grammar")?;
    Ok(right * PASS.1 >= PASS.0 * cases.len())
}

fn report(session: &mut Session<'_>, cases: &[Case], name: &str) -> Result<usize, Box<dyn Error>> {
    let (mut exact, mut same_video, mut refused, mut tokens) = (0, 0, 0, 0);
    let mut times: Vec<Duration> = Vec::with_capacity(cases.len());
    for case in cases {
        let started = Instant::now();
        let answer = session.ask(&case.text);
        times.push(started.elapsed());
        let answer = match answer {
            Ok(answer) => answer,
            Err(BrainError::LongTime) => {
                refused += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        tokens += answer.answer_tokens;
        let equal = same_edits(&case.want, &answer.understood);
        exact += usize::from(equal);
        same_video += usize::from(equal || video(&case.want) == video(&answer.understood));
        if !equal {
            println!(
                "  wrong {name}: {}\n    want {}\n    got  {}",
                case.text,
                short(&case.want),
                short(&answer.understood)
            );
        }
    }
    let total: Duration = times.iter().sum();
    times.sort();
    let at = |percent: usize| {
        times
            .get((times.len() - 1) * percent / 100)
            .map_or(0.0, |t| t.as_secs_f64() * 1000.0)
    };
    println!(
        "{name}: {exact}/{n} exact edits, {same_video}/{n} same video, {refused} refused | median {:.0} ms, p90 {:.0} ms, slowest {:.0} ms, {:.0} tokens/s",
        at(50),
        at(90),
        at(100),
        tokens as f64 / total.as_secs_f64(),
        n = cases.len(),
    );
    Ok(same_video)
}

fn read(path: &str) -> Result<Vec<Case>, Box<dyn Error>> {
    let cases: Result<Vec<Case>, Box<dyn Error>> =
        std::fs::read_to_string(path)?.lines().map(case).collect();
    let cases = cases?;
    if cases.is_empty() {
        Err("There are no requests in that file.".into())
    } else {
        Ok(cases)
    }
}

fn case(line: &str) -> Result<Case, Box<dyn Error>> {
    let line: Value = serde_json::from_str(line)?;
    let text = line["text"]
        .as_str()
        .ok_or("a request has no text")?
        .to_owned();
    let mut want = Understood::default();
    for call in line["calls"].as_array().ok_or("a request has no calls")? {
        if call["name"] == "unsupported" {
            want.unsupported = true;
            continue;
        }
        let mut edit = call["args"].clone();
        edit["action"] = call["name"].clone();
        if let Some(height) = edit["height"].as_f64() {
            edit["height"] = Value::from(height as u32);
        }
        want.edits.push(serde_json::from_value(edit)?);
    }
    Ok(Case { text, want })
}

fn actions(understood: &Understood) -> Vec<Action> {
    understood
        .edits
        .iter()
        .filter_map(|spec: &EditSpec| Action::try_from(spec).ok())
        .collect()
}

/// The same edits in any order. "60s" and "1m" are the same time.
fn same_edits(want: &Understood, got: &Understood) -> bool {
    let (want_edits, mut got_edits) = (actions(want), actions(got));
    want.unsupported == got.unsupported
        && want_edits.len() == got_edits.len()
        && want_edits.iter().all(|w| {
            got_edits
                .iter()
                .position(|g| g == w)
                .map(|i| got_edits.swap_remove(i))
                .is_some()
        })
}

/// What a four minute video would become, so "keep 0:00 to 0:08" equals "keep the first 8 seconds".
fn video(understood: &Understood) -> String {
    let mut edits = Edits::new(Source {
        duration: 240_000_000,
        width: 1920,
        height: 1080,
        audio: true,
    });
    let applied = edits.apply(&actions(understood), PastEnd::Clamp);
    format!(
        "{} {applied:?} {:?} {:?}",
        understood.unsupported,
        edits.timeline(),
        edits.output(1.0)
    )
}

fn short(understood: &Understood) -> String {
    let edits = serde_json::to_string(&understood.edits).unwrap_or_default();
    if understood.unsupported {
        format!("{edits} + unsupported")
    } else {
        edits
    }
}
