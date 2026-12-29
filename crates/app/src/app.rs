//! What the app does. How it looks is in `window` and `editor`.

use crate::bench::Bench;
use crate::film::{Film, Play, shown_name};
use crate::handed::{self, Handed};
use crate::hands::{Moving, Rewording};
use crate::latest::Latest;
use crate::news::{News, Post};
use crate::preview::Preview;
use crate::sound::Sound;
use crate::theme::{self, Icons};
use crate::thinking::{self, Request};
use crate::thumbnails::{self, Wanted};
use crate::{platform, window};
use eframe::egui::{Context, FontData, RawInput, ViewportCommand};
use saycut_core::{Action, EditError, Edits, Micros, PastEnd, Understood};
use saycut_media::{Done, MediaError, beside, best_decode, export};
use saycut_render::Gpu;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::thread::{self, JoinHandle};

const VIDEOS: [&str; 18] = [
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mts", "m2ts", "ts", "mpg", "mpeg", "wmv", "flv",
    "3gp", "ogv", "mxf", "asf", "gif",
];
const SECOND: f64 = 1_000_000.0;
const BYTES_PER_MB: f64 = 1_048_576.0;

pub struct Saycut {
    news: Receiver<News>,
    post: Post,
    gpu: Gpu,
    preview: Preview,
    sound: Arc<Sound>,
    thinking: Option<SyncSender<Request>>,
    thumbnails: Arc<Latest<Wanted>>,
    /// Counts up with every order to the preview. Answers to older ones are ignored.
    job: u64,
    opening: Option<u64>,
    choosing: bool,
    pub film: Option<Film>,
    pub saving: Option<Saving>,
    /// Closing was asked for once while saving.
    closing: bool,
    pub message: Option<String>,
    pub text: String,
    pub icons: Icons,
    fonts: Vec<(String, Arc<FontData>)>,
    fonts_asked: Vec<PathBuf>,
    /// Playing stopped only while something is being dragged.
    pub resume: bool,
    pub moving: Option<Moving>,
    pub rewording: Option<Rewording>,
    /// Edits to make once this video opens, from the agent that sent it.
    handed: Option<(u64, Handed)>,
    /// Requests the model hasn't answered yet.
    asked: usize,
    /// The newest order the preview is done with: its picture is on screen, or there is a message why not.
    answered: u64,
    bench: Option<Bench>,
}

pub struct Saving {
    /// The video and the version of its edits being saved.
    of: (u64, u64),
    percent: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Saving {
    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Relaxed)
    }
}

impl Drop for Saving {
    /// The unfinished file is removed by the export itself, so it gets the chance to.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // It reports its own trouble, and there is nobody left to tell.
            let _ = thread.join();
        }
    }
}

impl Saycut {
    pub fn new(
        creation: &eframe::CreationContext<'_>,
        video: Option<PathBuf>,
    ) -> Result<Self, saycut_render::RenderError> {
        let context = creation.egui_ctx.clone();
        theme::set_up(&context);
        let window = creation
            .wgpu_render_state
            .clone()
            .ok_or(saycut_render::RenderError::NoGpu)?;
        let name = window.adapter.get_info().name;
        let gpu = Gpu::new(window.device.clone(), window.queue.clone(), name);
        let (post, news) = Post::new(context.clone());
        let sound = Arc::new(Sound::start(post.clone()));
        let preview = Preview::start(gpu.clone(), window.clone(), sound.clone(), post.clone());
        preview.set_room(window::first_room(context.pixels_per_point()));
        let mut app = Self {
            news,
            thumbnails: thumbnails::start(gpu.clone(), window, post.clone()),
            post,
            gpu,
            preview,
            sound,
            thinking: None,
            job: 0,
            opening: None,
            choosing: false,
            film: None,
            saving: None,
            closing: false,
            message: None,
            text: String::new(),
            icons: Icons::default(),
            fonts: Vec::new(),
            fonts_asked: Vec::new(),
            resume: false,
            moving: None,
            rewording: None,
            handed: None,
            asked: 0,
            answered: 0,
            bench: Bench::from_environment(&video),
        };
        if let Some(video) = video.filter(|_| app.bench.is_none()) {
            app.open(video);
        } else if handed::is_expected() {
            handed::listen(app.post.clone());
        }
        Ok(app)
    }

    fn next_job(&mut self) -> u64 {
        self.job += 1;
        self.job
    }

    pub fn open(&mut self, path: PathBuf) {
        self.pause();
        self.message = None;
        let job = self.next_job();
        self.opening = Some(job);
        self.preview.open(job, path);
    }

    /// The system's own dialog, on its own thread so that the window keeps painting.
    pub fn choose(&mut self, frame: &eframe::Frame) {
        if self.choosing {
            return;
        }
        self.choosing = true;
        let dialog = rfd::FileDialog::new()
            .add_filter("Videos", &VIDEOS)
            .set_parent(frame);
        let post = self.post.clone();
        thread::spawn(move || post.send(News::Picked(dialog.pick_file())));
    }

    /// Reads what the workers have to say.
    fn listen(&mut self, context: &Context) {
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Picked(path) => {
                    self.choosing = false;
                    if let Some(path) = path {
                        self.open(path);
                    }
                }
                News::Handed(handed) => {
                    self.open(handed.path.clone());
                    self.handed = Some((self.job, handed));
                }
                News::Opened { job, opened } => self.opened(context, job, opened),
                News::Picture { job, picture } if job == self.job => self.picture(picture),
                News::Picture { .. } => {}
                News::Ended { job } => {
                    if let Some(film) = self.film.as_mut().filter(|_| job == self.job) {
                        film.ended = true;
                    }
                }
                News::Keyframes { file, times } => {
                    if let Some(film) = self.film_with(file) {
                        film.keyframes = Some(times);
                        film.asked.clear();
                    }
                }
                News::Thumbnail { file, time, canvas } => {
                    if let Some(film) = self.film_with(file) {
                        film.keep_thumbnail(time, canvas);
                    }
                }
                News::Understood {
                    file,
                    request,
                    answer,
                } => {
                    self.asked = self.asked.saturating_sub(1);
                    if self.film_with(file).is_some() {
                        match answer {
                            Ok(understood) => self.understood(request, &understood),
                            Err(error) => self.refuse(request, error.to_string()),
                        }
                    }
                }
                News::Saved(result) => self.saved(result),
                News::Font { name, data } => {
                    let data = Arc::new(FontData::from_owned(data));
                    self.fonts.push((name, data));
                    context.set_fonts(theme::fonts(&self.fonts));
                }
            }
        }
    }

    fn film_with(&mut self, file: u64) -> Option<&mut Film> {
        self.film.as_mut().filter(|film| film.file == file)
    }

    fn opened(
        &mut self,
        context: &Context,
        job: u64,
        opened: Result<(Box<saycut_media::Info>, crate::news::Picture), MediaError>,
    ) {
        if self.opening == Some(job) {
            self.opening = None;
        } else if opened.is_err() {
            return;
        }
        // An older one was overtaken, and dropping it says so.
        let handed = self.handed.take_if(|handed| handed.0 <= job);
        let handed = handed.filter(|handed| handed.0 == job);
        // A video that opened is the one the preview now has, even when another is already on its way.
        let film = opened.and_then(|(info, picture)| {
            let mut film = Film::new(job, *info, picture)?;
            if let Some((_, handed)) = &handed {
                film.change(|edits| edits.apply(&handed.edits, PastEnd::Refuse))?;
            }
            Ok(film)
        });
        if let Some((_, handed)) = handed {
            handed.answer(film.as_ref().err().map(ToString::to_string));
        }
        match film {
            Ok(film) => {
                let edited = film.version > 0;
                (self.moving, self.rewording, self.resume) = (None, None, false);
                self.need_fonts(&film.name);
                context
                    .send_viewport_cmd(ViewportCommand::Title(format!("{} - Saycut", film.name)));
                self.film = Some(film);
                self.answered = job;
                if self.job != job || edited {
                    self.refresh();
                }
            }
            Err(error) => {
                self.message = Some(error.to_string());
                self.refresh();
            }
        }
    }

    fn picture(&mut self, picture: Result<crate::news::Picture, MediaError>) {
        let Some(film) = &mut self.film else { return };
        match picture {
            Ok(picture) if film.play == Play::Paused => {
                film.picture = picture;
                self.answered = self.job;
            }
            Ok(picture) => film.ahead.push_back(picture),
            Err(error) => {
                self.message = Some(error.to_string());
                self.answered = self.job;
                self.pause();
            }
        }
    }

    /// Shows the video as it is now: the current frame, or playing on from it.
    pub fn refresh(&mut self) {
        let job = self.next_job();
        // Orders to a video that is about to be replaced would only slow the new one down.
        let Some(film) = self.film.as_mut().filter(|_| self.opening.is_none()) else {
            return;
        };
        film.ahead.clear();
        film.ended = false;
        if film.play == Play::Paused {
            let scene = match &self.moving {
                Some(moving) => film.held(moving.what),
                None => film.scene(),
            };
            return self.preview.show(job, scene);
        }
        film.play = Play::Starting;
        self.sound.prepare(job, &film.info, film.playing());
        self.preview.play(job, film.playing());
    }

    pub fn pause(&mut self) {
        if let Some(film) = &mut self.film
            && film.play != Play::Paused
        {
            film.play = Play::Paused;
            self.sound.stop();
            self.refresh();
        }
    }

    /// Forwards, or `back` towards the start.
    pub fn play(&mut self, back: bool) {
        if let Some(film) = &mut self.film {
            let duration = film.timeline.duration();
            if film.at >= duration && !back {
                film.at = 0;
            } else if film.at <= 0 && back {
                film.at = duration;
            }
            (film.play, film.back) = (Play::Starting, back);
            self.refresh();
        }
    }

    pub fn play_or_pause(&mut self) {
        match self.film.as_ref().map(|film| film.play) {
            Some(Play::Paused) => self.play(false),
            _ => self.pause(),
        }
    }

    /// Goes on in the same direction after a drag.
    pub fn resume_playing(&mut self) {
        if std::mem::take(&mut self.resume) {
            self.play(self.film.as_ref().is_some_and(|film| film.back));
        }
    }

    pub fn seek(&mut self, at: Micros) {
        if let Some(film) = &mut self.film {
            let at = at.clamp(0, film.timeline.duration());
            if at != film.at {
                film.at = at;
                self.refresh();
            }
        }
    }

    /// Goes a number of frames on, or back when it is negative.
    pub fn step(&mut self, frames: Micros) {
        self.pause();
        let Some(film) = &self.film else { return };
        let long = SECOND / film.info.fps.max(1.0) / film.timeline.factor;
        let at = film.at.min(film.timeline.duration() - 1);
        // To the middle of a frame, so that rounding never lands on the one beside it.
        let frame = (at as f64 / long).floor() as Micros + frames;
        self.seek(((frame as f64 + 0.5) * long) as Micros);
    }

    /// Keeps picture, playhead and sound together while playing.
    fn follow(&mut self, context: &Context) {
        let Some(film) = &mut self.film else { return };
        if film.play == Play::Paused {
            return;
        }
        let has_picture = !film.ahead.is_empty() || film.ended;
        if film.play == Play::Starting && self.sound.is_ready() && has_picture {
            film.play = Play::Playing;
            self.sound.go();
        }
        if film.play == Play::Playing
            && let Some(now) = self.sound.now(self.job)
            && film.follow(now)
        {
            return self.pause();
        }
        context.request_repaint();
    }

    pub fn ask(&mut self) {
        let text = self.text.trim().to_string();
        let Some(film) = self.film.as_ref().filter(|_| !text.is_empty()) else {
            return;
        };
        let request = Request {
            file: film.file,
            text,
        };
        let sent = self.thinking.as_ref().map(|to| to.try_send(request));
        if matches!(sent, Some(Ok(()))) {
            self.text.clear();
            self.message = None;
            self.asked += 1;
        }
    }

    fn understood(&mut self, request: String, understood: &Understood) {
        const NOT_POSSIBLE: &str = "Can't do that one.";
        let actions: Vec<Action> = understood
            .edits
            .iter()
            .filter_map(|edit| Action::try_from(edit).ok())
            .collect();
        let partly = understood.unsupported || actions.len() < understood.edits.len();
        if actions.is_empty() {
            return self.refuse(request, NOT_POSSIBLE.into());
        }
        match self.change(|edits| edits.apply(&actions, PastEnd::Clamp)) {
            Ok(()) => self.message = partly.then(|| NOT_POSSIBLE.into()),
            Err(error) => self.refuse(request, error.to_string()),
        }
    }

    /// Gives the words back, so they can be changed instead of typed again.
    fn refuse(&mut self, request: String, why: String) {
        if self.text.is_empty() {
            self.text = request;
        }
        self.message = Some(why);
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut Edits) -> Result<(), EditError>,
    ) -> Result<(), EditError> {
        if let Some(film) = &mut self.film {
            film.change(change)?;
            self.refresh();
        }
        Ok(())
    }

    /// For changes made by hand: a chip, undo or redo.
    pub fn edit(&mut self, change: impl FnOnce(&mut Edits) -> Result<(), EditError>) {
        self.message = self.change(change).err().map(|error| error.to_string());
    }

    pub fn save(&mut self) {
        let Some(film) = self.film.as_mut().filter(|_| self.saving.is_none()) else {
            return;
        };
        film.saved = None;
        self.message = None;
        let (info, edits) = (film.info.clone(), film.edits.clone());
        let of = (film.file, film.version);
        let (percent, cancel) = (
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (post, gpu) = (self.post.clone(), self.gpu.clone());
        let (shown, stop) = (percent.clone(), cancel.clone());
        let thread = thread::spawn(move || {
            let mut progress = |part: f64| {
                let now = (part * 100.0) as u32;
                if shown.swap(now, Ordering::Relaxed) != now {
                    post.wake();
                }
            };
            // The export puts the right ending on the name.
            let to = beside(&info.path, "mp4");
            let done = export(
                &info,
                &edits,
                &to,
                Some(&gpu),
                best_decode(&info),
                &stop,
                &mut progress,
            );
            post.send(News::Saved(done));
        });
        self.saving = Some(Saving {
            of,
            percent,
            cancel,
            thread: Some(thread),
        });
    }

    pub fn stop_saving(&self) {
        if let Some(saving) = &self.saving {
            saving.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn saved(&mut self, result: Result<Done, MediaError>) {
        let of = self.saving.take().map(|saving| saving.of);
        self.closing = false;
        match result {
            Ok(done) => {
                self.message = done.missed_limit.map(|limit| {
                    let limit = limit as f64 / BYTES_PER_MB;
                    format!("Couldn't get under {limit:.0} MB without cutting something.")
                });
                match &mut self.film {
                    Some(film) if of == Some((film.file, film.version)) => {
                        film.saved = Some(done.path);
                    }
                    // The window has moved on, so its title isn't the place to say it.
                    _ if self.message.is_none() => {
                        self.message = Some(format!("Saved as {}.", shown_name(&done.path)));
                    }
                    _ => {}
                }
            }
            Err(MediaError::Cancelled) => {}
            Err(error) => self.message = Some(error.to_string()),
        }
    }

    pub fn show_saved(&self) {
        if let Some(path) = self.film.as_ref().and_then(|film| film.saved.as_ref()) {
            platform::reveal(path);
        }
    }

    /// Tells the preview how large pictures can be. Playing carries on and picks it up by itself.
    pub fn set_room(&mut self, pixels: (u32, u32)) {
        let changed = self.preview.set_room(pixels);
        let paused = |film: &Film| film.play == Play::Paused;
        if changed && self.film.as_ref().is_some_and(paused) {
            self.refresh();
        }
    }

    /// Asks for the filmstrip pictures that aren't there yet.
    pub fn want_thumbnails(&mut self, times: Vec<Micros>, size: (u32, u32)) {
        let Some(film) = &mut self.film else { return };
        if film.asked != times {
            film.asked.clone_from(&times);
            let missing = times.into_iter();
            let mut missing: Vec<Micros> = missing
                .filter(|time| !film.thumbnails.contains_key(time))
                .collect();
            missing.dedup();
            if !missing.is_empty() || film.keyframes.is_none() {
                self.thumbnails.put(Wanted {
                    file: film.file,
                    info: film.info.clone(),
                    times: missing,
                    size,
                });
            }
        }
    }

    /// Fetches system fonts for writing that Inter doesn't have.
    pub fn need_fonts(&mut self, text: &str) {
        for path in platform::fonts_for(text) {
            if self.fonts_asked.contains(&path) {
                continue;
            }
            self.fonts_asked.push(path.clone());
            let post = self.post.clone();
            thread::spawn(move || {
                // Without it the letters show as boxes, which is all that can be done.
                if let Ok(data) = std::fs::read(&path) {
                    let name = path.to_string_lossy().into_owned();
                    post.send(News::Font { name, data });
                }
            });
        }
    }

    /// Nothing is on its way: the screen shows the newest edit, or a message why it can't.
    pub fn is_settled(&self) -> bool {
        self.opening.is_none() && self.asked == 0 && self.answered == self.job
    }

    fn close(&mut self, context: &Context) {
        let asked = context.input(|input| input.viewport().close_requested());
        if asked && self.saving.is_some() && !self.closing {
            self.closing = true;
            self.message = Some("Still saving. Close again to stop it.".into());
            context.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }
}

impl eframe::App for Saycut {
    fn raw_input_hook(&mut self, _: &Context, input: &mut RawInput) {
        if let Some(bench) = &self.bench {
            bench.ignore(input);
        }
    }

    fn logic(&mut self, context: &Context, _: &mut eframe::Frame) {
        if let Some(bench) = &mut self.bench {
            bench.rest(context);
        }
        self.listen(context);
        self.close(context);
        self.follow(context);
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        if let Some(mut bench) = self.bench.take() {
            bench.step(self, ui.ctx());
            self.bench = Some(bench);
        }
        self.window(ui, frame);
        // The model loads after the first picture of the window, so it never delays it.
        if self.thinking.is_none() {
            self.thinking = Some(thinking::start(self.post.clone()));
        }
    }
}
