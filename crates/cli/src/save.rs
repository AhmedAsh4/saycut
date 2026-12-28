//! `saycut <video> "<request>"`: one video in, one file out.

use crate::Exit;
use crate::work::{Ask, Failure, Job, Model, Report, run as work};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Order {
    pub video: PathBuf,
    pub request: String,
    pub to: Option<PathBuf>,
    pub json: bool,
}

impl Order {
    /// Options may come anywhere. `None` when the words don't add up to one video and one request.
    pub fn read(args: &[&str]) -> Option<Self> {
        let mut order = Self::default();
        let mut plain = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--json" => order.json = true,
                "-o" if order.to.is_none() => order.to = Some(args.next()?.into()),
                "-o" => return None,
                other if other.starts_with("--") => return None,
                other => plain.push(other),
            }
        }
        let [video, request] = plain[..] else {
            return None;
        };
        order.video = video.into();
        order.request = request.into();
        Some(order)
    }
}

pub fn run(order: Order) -> Exit {
    let cancel = Arc::new(AtomicBool::new(false));
    watch_ctrl_c(cancel.clone());
    let json = order.json;
    let job = Job {
        input: order.video,
        ask: Ask::Words(order.request),
        output: order.to,
        dry_run: false,
    };
    let watched = std::io::stderr().is_terminal();
    let mut last = -1;
    let mut progress = |part: f64| {
        let percent = (part * 100.0) as i32;
        if watched && percent > last {
            last = percent;
            eprint!("\r{percent}%");
            // Only a progress number: nothing is lost if it doesn't show.
            let _ = std::io::stderr().flush();
        }
    };
    let result = work(&job, &Model::default(), &cancel, &mut progress);
    if watched {
        eprint!("\r");
    }
    let (text, exit) = match &result {
        Ok(report) if json => (serde_json::to_string(report).ok(), done(report)),
        Ok(report) => (Some(describe(report)), done(report)),
        Err(failure) => {
            eprintln!("{failure}");
            let text = json.then(|| error_json(&failure.to_string()));
            let exit = match failure {
                Failure::Failed(_) => Exit::Failed,
                Failure::Refused(_) => Exit::Refused,
                Failure::Cancelled => Exit::Cancelled,
            };
            (text, exit)
        }
    };
    // With stdout closed there is nobody to tell, and the exit code still says what happened.
    if let Some(text) = text {
        let _ = writeln!(std::io::stdout(), "{text}");
    }
    exit
}

pub fn error_json(why: &str) -> String {
    serde_json::json!({ "error": why }).to_string()
}

fn done(report: &Report) -> Exit {
    if report.not_done.is_empty() {
        Exit::Done
    } else {
        Exit::Partly
    }
}

fn describe(report: &Report) -> String {
    for missing in &report.not_done {
        eprintln!("{missing}");
    }
    let how = match report.export {
        "copied" => "copied without encoding",
        "smart_cut" => "only the cut edges encoded",
        "sound_only" => "sound only",
        other => other,
    };
    eprintln!(
        "{} s, {} MB, {how}",
        report.duration,
        report.size_mb.unwrap_or_default()
    );
    format!("Saved as {}", report.output.as_deref().unwrap_or_default())
}

/// Ctrl+C stops the export, which removes its unfinished file.
fn watch_ctrl_c(cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        // Without this, Ctrl+C still ends the program, as it does by default.
        let Ok(runtime) = runtime else { return };
        runtime.block_on(async {
            while tokio::signal::ctrl_c().await.is_ok() {
                cancel.store(true, Ordering::Relaxed);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_may_come_anywhere() {
        let want = Order {
            video: "in.mp4".into(),
            request: "make it vertical".into(),
            to: Some("out.mp4".into()),
            json: true,
        };
        for args in [
            ["in.mp4", "make it vertical", "-o", "out.mp4", "--json"],
            ["--json", "-o", "out.mp4", "in.mp4", "make it vertical"],
        ] {
            assert_eq!(Order::read(&args), Some(want.clone()));
        }
        for args in [
            &["in.mp4"][..],
            &["in.mp4", "mute", "extra"],
            &["in.mp4", "mute", "-o"],
            &["in.mp4", "mute", "--jsn"],
            &["in.mp4", "mute", "-o", "a", "-o", "b"],
        ] {
            assert_eq!(Order::read(args), None, "{args:?}");
        }
    }
}
