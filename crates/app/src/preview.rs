//! The preview thread: opens videos, finds and draws the frame at a moment, and plays from there.

use crate::canvas::{Canvas, Pool};
use crate::latest::Latest;
use crate::news::{News, Picture, Post};
use crate::sound::Sound;
use eframe::egui_wgpu::RenderState;
use saycut_core::{Edits, Micros, Output, Timeline};
use saycut_media::{Decode, EditedFrames, Info, MediaError, VideoFrame, VideoReader, look, probe};
use saycut_render::{Gpu, Renderer};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

/// Frames drawn ahead of time, plus the one on screen and the one it replaced.
const CANVASES: usize = 8;
/// After this long with nothing asked, the decoder and its frames are given back. Opening it again is quick.
const RESTED: Duration = Duration::from_secs(10);
/// How long to wait for the window to finish with a canvas.
const BREATH: Duration = Duration::from_millis(2);

/// The edited video at a moment of it.
#[derive(Clone)]
pub struct Scene {
    pub timeline: Timeline,
    pub output: Output,
    pub at: Micros,
}

enum Order {
    Open(PathBuf),
    Show(Scene),
    Play(Scene),
}

pub struct Preview {
    orders: Arc<Latest<(u64, Order)>>,
    room: Arc<Room>,
}

/// The largest picture that fits the window, in real pixels.
#[derive(Default)]
struct Room(AtomicU32, AtomicU32);

impl Preview {
    pub fn start(gpu: Gpu, window: RenderState, sound: Arc<Sound>, post: Post) -> Self {
        let orders = Arc::new(Latest::default());
        let room = Arc::new(Room::default());
        let (theirs, size) = (orders.clone(), room.clone());
        thread::spawn(move || {
            let renderer = Renderer::new(&gpu);
            renderer.warm_up();
            let worker = Worker {
                gpu,
                renderer,
                window,
                room: size,
                sound,
                post,
                pool: Pool::default(),
                film: None,
            };
            worker.run(&theirs);
        });
        Self { orders, room }
    }

    /// Returns whether the room changed.
    pub fn set_room(&self, (width, height): (u32, u32)) -> bool {
        let before = self.room.0.swap(width, Ordering::Relaxed);
        self.room.1.swap(height, Ordering::Relaxed) != height || before != width
    }

    pub fn open(&self, job: u64, path: PathBuf) {
        self.orders.put((job, Order::Open(path)));
    }

    pub fn show(&self, job: u64, scene: Scene) {
        self.orders.put((job, Order::Show(scene)));
    }

    pub fn play(&self, job: u64, scene: Scene) {
        self.orders.put((job, Order::Play(scene)));
    }
}

/// An open video. The decoder is either resting here or lent to the frames being played.
struct Film {
    info: Info,
    decode: Decode,
    reader: Option<VideoReader>,
    playing: Option<(u64, Scene, EditedFrames)>,
    /// The moment of the original whose frame is on the graphics card.
    uploaded: Option<Micros>,
}

struct Worker {
    gpu: Gpu,
    renderer: Renderer,
    window: RenderState,
    room: Arc<Room>,
    sound: Arc<Sound>,
    post: Post,
    pool: Pool,
    film: Option<Film>,
}

impl Worker {
    fn run(mut self, orders: &Latest<(u64, Order)>) {
        loop {
            let playing = self
                .film
                .as_ref()
                .is_some_and(|film| film.playing.is_some());
            let order = if playing {
                orders.wait_at_most(Duration::ZERO)
            } else {
                orders.wait_at_most(RESTED).or_else(|| {
                    self.lighten();
                    Some(orders.wait())
                })
            };
            match order {
                Some((job, Order::Open(path))) => {
                    let opened = self.open(&path);
                    self.post.send(News::Opened { job, opened });
                }
                Some((job, Order::Show(scene))) => {
                    if let Some(picture) = self.show(&scene).transpose() {
                        self.post.send(News::Picture { job, picture });
                    }
                }
                Some((job, Order::Play(scene))) => {
                    if let Some(film) = &mut self.film
                        && let Err(error) = film.play(job, scene)
                    {
                        let picture = Err(error);
                        self.post.send(News::Picture { job, picture });
                    }
                }
                None => self.play_on(orders),
            }
        }
    }

    /// Gives back all that isn't needed to keep showing the same frame, whatever edits are made to it.
    fn lighten(&mut self) {
        if std::env::var("SAYCUT_OLD").is_ok_and(|old| old.contains("rest")) {
            return;
        }
        if let Some(film) = &mut self.film {
            film.reader = None;
        }
        self.pool.shrink();
        self.gpu.tidy();
    }

    fn open(&mut self, path: &std::path::Path) -> Result<(Box<Info>, Picture), MediaError> {
        let info = probe(path)?;
        let edits = Edits::new(info.source());
        let scene = Scene {
            timeline: edits.timeline(),
            output: edits.output(1.0)?,
            at: 0,
        };
        let film = Film {
            info: info.clone(),
            decode: if std::env::var("SAYCUT_OLD").is_ok_and(|old| old.contains("slim")) {
                Decode::Slim
            } else if std::env::var("SAYCUT_OLD").is_ok_and(|old| old.contains("nohw")) {
                Decode::Software
            } else {
                Decode::Hardware
            },
            reader: None,
            playing: None,
            uploaded: None,
        };
        // The old video stays open unless this one really shows a picture.
        let before = self.film.replace(film);
        match self.show(&scene) {
            Ok(Some(picture)) => Ok((Box::new(info), picture)),
            other => {
                self.film = before;
                if let Some(film) = &mut self.film {
                    film.uploaded = None;
                }
                Err(other.err().unwrap_or(MediaError::NoVideo))
            }
        }
    }

    /// `None` when no video is open.
    fn show(&mut self, scene: &Scene) -> Result<Option<Picture>, MediaError> {
        let Some(film) = &mut self.film else {
            return Ok(None);
        };
        film.rest();
        let source = scene.timeline.source_at(scene.at);
        if film.uploaded != Some(source) {
            film.uploaded = None;
            let frame = film.frame(source)?;
            upload(&mut self.renderer, &film.info, &frame)?;
            film.uploaded = Some(source);
        }
        loop {
            // Every canvas is busy only for as long as the window takes to paint.
            if let Some(canvas) = self.draw(&scene.output, scene.at)? {
                return Ok(Some(picture(&scene.output, scene.at, canvas)));
            }
            thread::sleep(BREATH);
        }
    }

    /// Gets one more frame ready, or waits a moment when enough are.
    fn play_on(&mut self, orders: &Latest<(u64, Order)>) {
        let Some(film) = &mut self.film else { return };
        let Some((job, scene, frames)) = &mut film.playing else {
            return;
        };
        let (job, output) = (*job, scene.output);
        let now = self.sound.now(job).unwrap_or(scene.at);
        let shot = match frames.next(now) {
            Ok(Some(shot)) => shot,
            Ok(None) => {
                film.rest();
                return self.post.send(News::Ended { job });
            }
            Err(error) => {
                film.rest();
                let picture = Err(error);
                return self.post.send(News::Picture { job, picture });
            }
        };
        film.uploaded = None;
        let mut drawn = upload(&mut self.renderer, &film.info, &shot.frame).map(|()| None);
        while let Ok(None) = drawn {
            drawn = self.draw(&output, shot.at);
            if let Ok(None) = drawn {
                if orders.is_waiting() {
                    return;
                }
                thread::sleep(BREATH);
            }
        }
        let picture = drawn.and_then(|canvas| {
            let canvas = canvas.ok_or(MediaError::NoVideo)?;
            Ok(picture(&output, shot.at, canvas))
        });
        if picture.is_err()
            && let Some(film) = &mut self.film
        {
            film.rest();
        }
        self.post.send(News::Picture { job, picture });
    }

    /// Draws what was uploaded, with the same pass an export uses. `None` while no canvas is free.
    fn draw(&mut self, output: &Output, at: Micros) -> Result<Option<Arc<Canvas>>, MediaError> {
        let room = (
            self.room.0.load(Ordering::Relaxed).max(2),
            self.room.1.load(Ordering::Relaxed).max(2),
        );
        let (width, height) = output.frame.canvas;
        let scale = (f64::from(room.0) / f64::from(width))
            .min(f64::from(room.1) / f64::from(height))
            .min(1.0);
        let small = Output {
            frame: output.frame.scaled(scale),
            ..*output
        };
        let size = small.frame.canvas;
        let (renderer, window) = (&self.renderer, &self.window);
        let make = || Canvas::new(renderer, window, size);
        let Some(canvas) = self.pool.free(
            if std::env::var("SAYCUT_OLD").is_ok_and(|old| old.contains("few")) {
                3
            } else {
                CANVASES
            },
            make,
            size,
        ) else {
            return Ok(None);
        };
        self.renderer.show(&look(&small, at), &canvas.view)?;
        Ok(Some(canvas))
    }
}

impl Film {
    fn reader(&mut self) -> Result<VideoReader, MediaError> {
        match self.reader.take() {
            Some(reader) => Ok(reader),
            None => VideoReader::open(&self.info, self.decode),
        }
    }

    /// The frame on screen at a moment of the original.
    fn frame(&mut self, source: Micros) -> Result<VideoFrame, MediaError> {
        let mut reader = self.reader()?;
        match reader.at(source) {
            // Some drivers decode but can't hand the picture over.
            Err(MediaError::Internal(..)) if self.decode == Decode::Hardware => {
                self.decode = Decode::Software;
                self.frame(source)
            }
            found => {
                self.reader = Some(reader);
                found?.ok_or(MediaError::Damaged(source))
            }
        }
    }

    fn play(&mut self, job: u64, scene: Scene) -> Result<(), MediaError> {
        self.rest();
        let reader = self.reader()?;
        let frames = EditedFrames::new(reader, &scene.timeline, scene.at);
        self.playing = Some((job, scene, frames));
        Ok(())
    }

    /// Stops playing and takes the decoder back.
    fn rest(&mut self) {
        if let Some((_, _, frames)) = self.playing.take() {
            self.reader = Some(frames.into_reader());
        }
    }
}

fn upload(renderer: &mut Renderer, info: &Info, frame: &VideoFrame) -> Result<(), MediaError> {
    let planes = frame.planes(info.stored).ok_or(MediaError::UnknownCodec)?;
    renderer.upload(&planes);
    Ok(())
}

fn picture(output: &Output, at: Micros, canvas: Arc<Canvas>) -> Picture {
    Picture {
        at,
        canvas,
        shape: output.frame.canvas,
    }
}
