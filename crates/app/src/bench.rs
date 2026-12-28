//! Drives the real window through the budgets and prints what it measured. `saycut bench` starts it.

use crate::app::Saycut;
use crate::film::Play;
use eframe::egui::{Context, ViewportCommand};
use saycut_core::Micros;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// When this program was started, in microseconds since 1970.
pub const STARTED: &str = "SAYCUT_BENCH";
const SEEKS: usize = 40;
const REQUESTS: [&str; 4] = [
    "make it vertical",
    "cut the first 2 seconds",
    "make it black and white",
    "mute it",
];
const LONGEST_PLAY: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(8);

enum Stage {
    Launch,
    Open,
    /// The first request also waits for the model to load, so it isn't measured.
    Model,
    Ask(usize),
    Seek(usize),
    Play,
    Settle,
    Idle,
}

pub struct Bench {
    started: Duration,
    video: PathBuf,
    stage: Stage,
    since: Instant,
    /// The change is in the frame being painted. It counts once that frame is out.
    painted: bool,
    times: Vec<f64>,
}

impl Bench {
    /// `None` unless this run is a benchmark.
    pub fn from_environment(video: &Option<PathBuf>) -> Option<Self> {
        let started = std::env::var(STARTED).ok()?.parse().ok()?;
        Some(Self {
            started: Duration::from_micros(started),
            video: video.clone()?,
            stage: Stage::Launch,
            since: Instant::now(),
            painted: false,
            times: Vec::new(),
        })
    }

    /// Called at the start of every frame.
    pub fn step(&mut self, app: &mut Saycut, context: &Context) {
        context.request_repaint_after(Duration::from_millis(200));
        if matches!(self.stage, Stage::Open) && app.film.is_none() && app.message.is_some() {
            return context.send_viewport_cmd(ViewportCommand::Close);
        }
        let done = match self.stage {
            Stage::Launch => true,
            Stage::Play => {
                app.film
                    .as_ref()
                    .is_some_and(|film| film.play == Play::Paused)
                    || self.since.elapsed() > LONGEST_PLAY
            }
            Stage::Settle => self.since.elapsed() > Duration::from_secs(2),
            Stage::Idle => {
                context.request_repaint_after(IDLE);
                self.since.elapsed() > IDLE
            }
            _ => app.is_settled(),
        };
        if !done {
            self.painted = false;
        } else if self.painted {
            self.painted = false;
            self.next(app, context);
        } else {
            self.painted = true;
            context.request_repaint();
        }
    }

    fn next(&mut self, app: &mut Saycut, context: &Context) {
        let took = self.since.elapsed().as_secs_f64() * 1000.0;
        self.stage = match self.stage {
            Stage::Launch => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let took = now.unwrap_or_default().saturating_sub(self.started);
                println!("launch\t{:.0}", took.as_secs_f64() * 1000.0);
                app.open(self.video.clone());
                Stage::Open
            }
            Stage::Open => {
                println!("open\t{took:.0}");
                ask(app, "loud");
                Stage::Model
            }
            Stage::Model => {
                ask(app, REQUESTS[0]);
                Stage::Ask(0)
            }
            Stage::Ask(n) => {
                self.times.push(took);
                app.edit(|edits| {
                    edits.undo();
                    Ok(())
                });
                match REQUESTS.get(n + 1) {
                    Some(request) => {
                        ask(app, request);
                        Stage::Ask(n + 1)
                    }
                    None => {
                        self.report("edit");
                        seek(app, 0);
                        Stage::Seek(0)
                    }
                }
            }
            Stage::Seek(n) => {
                self.times.push(took);
                if n + 1 < SEEKS {
                    seek(app, n + 1);
                    Stage::Seek(n + 1)
                } else {
                    self.report("seek");
                    app.seek(0);
                    app.play();
                    Stage::Play
                }
            }
            Stage::Play => {
                if let Some(film) = &app.film {
                    // Frames can also be skipped before they are drawn, so what was seen is compared with
                    // what there was to see.
                    let seconds = film.at as f64 / 1e6;
                    let there = (seconds * film.info.fps).round() as usize;
                    let seen = film.played - film.dropped;
                    println!(
                        "play\t{}\t{there}\t{seconds:.1}",
                        there.saturating_sub(seen)
                    );
                }
                if let Some(why) = &app.message {
                    println!("trouble\t{why}");
                }
                app.pause();
                Stage::Settle
            }
            Stage::Settle => {
                println!("idle");
                Stage::Idle
            }
            Stage::Idle => {
                println!("done");
                context.send_viewport_cmd(ViewportCommand::Close);
                Stage::Idle
            }
        };
        self.since = Instant::now();
    }

    /// The middle and the worst.
    fn report(&mut self, name: &str) {
        self.times.sort_by(f64::total_cmp);
        if let (Some(middle), Some(worst)) =
            (self.times.get(self.times.len() / 2), self.times.last())
        {
            println!("{name}\t{middle:.0}\t{worst:.0}");
        }
        self.times.clear();
    }
}

fn ask(app: &mut Saycut, request: &str) {
    app.text = request.into();
    app.ask();
}

/// Spread over the video without a pattern.
fn seek(app: &mut Saycut, n: usize) {
    let duration = app.film.as_ref().map_or(0, |film| film.timeline.duration());
    let part = duration / SEEKS as Micros;
    app.seek(part * (n * 17 % SEEKS) as Micros + part / 2);
}
