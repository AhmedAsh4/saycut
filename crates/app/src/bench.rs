//! Drives the real window through the budgets and prints what it measured. `saycut bench` starts it.

use crate::app::Saycut;
use crate::film::Play;
use crate::preview::RESTED;
use eframe::egui::{Context, Event, Key, RawInput, ViewportCommand};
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
const REST: Duration = Duration::from_secs(12);
// Otherwise the seek after a rest would find the decoder still open.
const _: () = assert!(REST.as_secs() > RESTED.as_secs());

enum Stage {
    Launch,
    Open,
    /// The first request also waits for the model to load, so it isn't measured.
    Model,
    Ask(usize),
    Seek(usize),
    Play,
    Settle,
    /// Nothing to do, with the window in view.
    Rest,
    /// One seek after that, which has to open the decoder again.
    Wake,
    Reopen,
    /// Long enough for the decoder to close, so that isn't counted while minimised.
    Calm,
    /// Nothing to do again, now minimised.
    Minimised,
    Done,
}

pub struct Bench {
    started: Duration,
    video: PathBuf,
    stage: Stage,
    since: Instant,
    /// The change is in the frame being painted. It counts once that frame is out.
    painted: bool,
    times: Vec<f64>,
    /// Frames painted while there was nothing to paint.
    frames: usize,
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
            frames: 0,
        })
    }

    /// Keeps a person or another program from steering the window while it is measured, and says when one tried.
    pub fn ignore(&self, input: &mut RawInput) {
        for event in &input.events {
            let what = match event {
                Event::PointerButton {
                    pos, pressed: true, ..
                } => format!("a mouse click at {:.0}, {:.0}", pos.x, pos.y),
                // The window opens over whatever was being typed, so what was typed stays private.
                Event::Key {
                    key, pressed: true, ..
                } => match key {
                    Key::Space | Key::Enter => format!("the {} key", key.name()),
                    _ => "another key".into(),
                },
                Event::AccessKitActionRequest(request) => {
                    format!("{:?} from another program", request.action)
                }
                _ => continue,
            };
            println!("ignored\t{what}");
        }
        let focus = |event: &Event| matches!(event, Event::WindowFocused(_));
        input.events.retain(focus);
        input.dropped_files.clear();
        input.hovered_files.clear();
    }

    /// Called whenever the window wakes up, even when it is minimised and paints nothing.
    pub fn rest(&mut self, context: &Context) {
        if !matches!(self.stage, Stage::Rest | Stage::Calm | Stage::Minimised) {
            return;
        }
        if let Some(left) = REST.checked_sub(self.since.elapsed()) {
            self.frames += 1;
            return context.request_repaint_after(left);
        }
        match self.stage {
            Stage::Rest => {
                ask_starter(&format!("rested\tin view\t{}", self.frames));
                ask_starter("memory\tleft alone");
                self.stage = Stage::Wake;
                context.request_repaint();
            }
            Stage::Calm => {
                context.send_viewport_cmd(ViewportCommand::Minimized(true));
                self.start_rest(Stage::Minimised);
                context.request_repaint_after(REST);
            }
            _ => {
                ask_starter(&format!("rested\tminimised\t{}", self.frames));
                self.stage = Stage::Done;
                context.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn start_rest(&mut self, stage: Stage) {
        println!("rest");
        self.stage = stage;
        self.since = Instant::now();
        self.frames = 0;
    }

    /// Called at the start of every frame.
    pub fn step(&mut self, app: &mut Saycut, context: &Context) {
        if matches!(
            self.stage,
            Stage::Rest | Stage::Calm | Stage::Minimised | Stage::Done
        ) {
            return;
        }
        context.request_repaint_after(Duration::from_millis(200));
        if matches!(self.stage, Stage::Open) && app.film.is_none() && app.message.is_some() {
            return context.send_viewport_cmd(ViewportCommand::Close);
        }
        let done = match self.stage {
            Stage::Launch | Stage::Wake => true,
            Stage::Play => {
                app.film
                    .as_ref()
                    .is_some_and(|film| film.play == Play::Paused)
                    || self.since.elapsed() > LONGEST_PLAY
            }
            Stage::Settle => self.since.elapsed() > Duration::from_secs(2),
            _ => app.is_settled(),
        };
        if !done {
            self.painted = false;
        } else if self.painted {
            self.painted = false;
            self.next(app);
        } else {
            self.painted = true;
            context.request_repaint();
        }
    }

    fn next(&mut self, app: &mut Saycut) {
        let took = self.since.elapsed().as_secs_f64() * 1000.0;
        let trouble = app.message.take();
        if let Some(why) = &trouble {
            println!("trouble\t{why}");
        }
        self.stage = match self.stage {
            Stage::Launch => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let took = now.unwrap_or_default().saturating_sub(self.started);
                println!("launch\t{:.0}", took.as_secs_f64() * 1000.0);
                ask_starter("memory\tno video yet");
                app.open(self.video.clone());
                Stage::Open
            }
            Stage::Open => {
                println!("open\t{took:.0}");
                ask_starter("memory\topen");
                ask(app, "loud");
                Stage::Model
            }
            Stage::Model => {
                ask_starter("memory\tand the model loaded");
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
                    app.play(false);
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
                if trouble.is_none()
                    && self.since.elapsed() <= LONGEST_PLAY
                    && let Some(film) = &app.film
                    && film.at < film.timeline.duration()
                {
                    println!("trouble\tit paused by itself");
                }
                app.pause();
                Stage::Settle
            }
            Stage::Settle => {
                ask_starter("memory\tand played");
                return self.start_rest(Stage::Rest);
            }
            Stage::Wake => {
                // Playing left it at the end or a minute in, so the middle is somewhere else.
                seek(app, SEEKS / 2);
                Stage::Reopen
            }
            Stage::Reopen => {
                println!("reopen\t{took:.0}");
                Stage::Calm
            }
            // `rest` looks after these.
            Stage::Rest | Stage::Calm | Stage::Minimised | Stage::Done => return,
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

/// Says something and waits until whoever started this has measured what it needs. Nothing is timed meanwhile.
fn ask_starter(line: &str) {
    println!("{line}");
    // With nobody there to answer, this returns at once.
    let _ = std::io::stdin().read_line(&mut String::new());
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
