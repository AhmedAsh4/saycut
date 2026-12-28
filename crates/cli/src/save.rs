//! `saycut <video> "<request>"`: one video in, one file out.

use crate::{Outcome, load};
use saycut_brain::default_threads;
use saycut_core::{Action, Edits, PastEnd};
use saycut_media::{Decode, Route, beside, export, probe};
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub fn run(video: &str, request: &str, to: Option<&str>) -> Outcome {
    let video = Path::new(video);
    // A bad file is found before the model loads.
    let info = probe(video)?;
    let brain = load()?;
    let answer = brain.session(default_threads())?.ask(request)?.understood;
    if answer.unsupported {
        eprintln!("Can't do that one.");
    }
    if answer.edits.is_empty() {
        return Ok(false);
    }
    let actions = answer
        .edits
        .iter()
        .map(Action::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let mut edits = Edits::new(info.source());
    edits.apply(&actions, PastEnd::Refuse)?;
    let to = to.map_or_else(|| beside(video, "mp4"), Into::into);
    let watched = std::io::stderr().is_terminal();
    let mut shown = -1;
    let mut progress = |part: f64| {
        let percent = (part * 100.0) as i32;
        if watched && percent > shown {
            shown = percent;
            eprint!("\r{percent}%");
            // Only a progress number: nothing is lost if it doesn't show.
            let _ = std::io::stderr().flush();
        }
    };
    let done = export(
        &info,
        &edits,
        &to,
        None,
        Decode::Hardware,
        &AtomicBool::new(false),
        &mut progress,
    )?;
    if watched {
        eprint!("\r");
    }
    writeln!(std::io::stdout(), "Saved as {}", done.path.display())?;
    let how = match done.route {
        Route::Copy => "copied without encoding",
        Route::SmartCut => "only the cut edges encoded",
        Route::Encode => "encoded",
        Route::SoundOnly => "sound only",
    };
    let with = done
        .encoder
        .map(|name| format!(" with {name}"))
        .unwrap_or_default();
    eprintln!(
        "{:.1} s, {:.1} MB, {how}{with}",
        done.duration as f64 / 1e6,
        done.bytes as f64 / 1_048_576.0
    );
    if let Some(limit) = done.missed_limit {
        eprintln!(
            "Couldn't get under {:.1} MB without cutting something.",
            limit as f64 / 1_048_576.0
        );
    }
    Ok(!answer.unsupported)
}
