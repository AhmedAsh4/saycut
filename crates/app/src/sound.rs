//! Sound, and the clock everything else follows. While sound plays, the speakers decide what time it is.

use crate::latest::Latest;
use crate::news::Post;
use crate::preview::Scene;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, OutputCallbackInfo, Stream, StreamConfig};
use saycut_core::Micros;
use saycut_media::{EditedAudio, Info};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Sound decoded ahead of time, in seconds.
const AHEAD: f64 = 0.3;
const REFILL: Duration = Duration::from_millis(20);

/// What the speakers' callback, the decoding thread and the window share. Locks are held for a copy at most.
#[derive(Default)]
struct State {
    job: u64,
    /// Speakers and first picture are ready, so time runs.
    going: bool,
    ready: bool,
    /// Sound is on its way, so the clock waits for it when it is late.
    audible: bool,
    /// Interleaved, `channels` to a frame.
    samples: VecDeque<f32>,
    channels: usize,
    /// Where in the edited video this began, and how many samples of it the speakers have had since.
    from: Micros,
    played: i64,
    /// It was, or will be, this moment of the video at this moment of the day.
    clock: Option<(Micros, Instant)>,
}

enum Order {
    Play(u64, Box<Info>, Scene),
    Stop,
}

pub struct Sound {
    state: Arc<Mutex<State>>,
    orders: Arc<Latest<Order>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sound {
    pub fn start(post: Post) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let orders = Arc::new(Latest::default());
        let (shared, inbox) = (state.clone(), orders.clone());
        thread::spawn(move || {
            Worker {
                state: shared,
                post,
                speakers: None,
                playing: None,
            }
            .run(&inbox);
        });
        Self { state, orders }
    }

    /// Gets the sound from this moment ready. Time stands still until `go`.
    pub fn prepare(&self, job: u64, info: &Info, scene: Scene) {
        *lock(&self.state) = State {
            job,
            from: scene.at,
            ..State::default()
        };
        let info = Box::new(info.clone());
        self.orders.put(Order::Play(job, info, scene));
    }

    /// Whether `go` would start sound and picture together.
    pub fn is_ready(&self) -> bool {
        lock(&self.state).ready
    }

    pub fn go(&self) {
        let mut state = lock(&self.state);
        state.going = true;
        state.clock = Some((state.from, Instant::now()));
    }

    pub fn stop(&self) {
        *lock(&self.state) = State::default();
        self.orders.put(Order::Stop);
    }

    /// The moment of the edited video being heard now. `None` when that job isn't playing.
    pub fn now(&self, job: u64) -> Option<Micros> {
        let state = lock(&self.state);
        let (at, since) = state.clock.filter(|_| state.job == job)?;
        Some(at + micros_between(since, Instant::now()))
    }
}

fn micros_between(from: Instant, to: Instant) -> Micros {
    let part = |time: Duration| time.as_micros() as Micros;
    part(to.saturating_duration_since(from)) - part(from.saturating_duration_since(to))
}

struct Speakers {
    device: DeviceId,
    stream: Stream,
    rate: u32,
    failed: Arc<Mutex<bool>>,
}

struct Worker {
    state: Arc<Mutex<State>>,
    post: Post,
    speakers: Option<Speakers>,
    playing: Option<(u64, EditedAudio)>,
}

impl Worker {
    fn run(mut self, inbox: &Latest<Order>) {
        loop {
            let order = if self.playing.is_some() {
                inbox.wait_at_most(REFILL)
            } else {
                Some(inbox.wait())
            };
            match order {
                // Something newer has been asked for since.
                Some(Order::Play(job, ..)) if lock(&self.state).job != job => {}
                Some(Order::Play(job, info, scene)) => {
                    // Without speakers the video still plays, on the computer's own clock.
                    self.playing = self.prepare(&info, &scene).map(|sound| (job, sound));
                    self.fill();
                    // Sound that broke or ended at once must not hold the clock.
                    let audible = self.playing.is_some();
                    let mut state = lock(&self.state);
                    if state.job == job {
                        (state.ready, state.audible) = (true, audible);
                    }
                    drop(state);
                    self.post.wake();
                }
                Some(Order::Stop) => {
                    self.playing = None;
                    if let Some(speakers) = &self.speakers
                        && speakers.stream.pause().is_err()
                    {
                        self.speakers = None;
                    }
                }
                None => self.fill(),
            }
        }
    }

    fn prepare(&mut self, info: &Info, scene: &Scene) -> Option<EditedAudio> {
        if !scene.output.audio || info.audio.is_none() {
            return None;
        }
        let device = cpal::default_host().default_output_device()?;
        let id = device.id().ok()?;
        let usable = |speakers: &Speakers| {
            speakers.device == id
                && !*speakers
                    .failed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
        };
        if !self.speakers.as_ref().is_some_and(usable) {
            self.speakers = None;
            self.speakers = open(&device, id, &self.state);
        }
        let speakers = self.speakers.as_ref()?;
        let (timeline, output) = (&scene.timeline, scene.output);
        let sound = EditedAudio::play(info, timeline, output, scene.at, speakers.rate).ok()??;
        speakers.stream.play().ok()?;
        Some(sound)
    }

    /// Tops up what is waiting to be played.
    fn fill(&mut self) {
        let Some((job, sound)) = &mut self.playing else {
            return;
        };
        let channels = sound.channels();
        let enough = (f64::from(sound.rate()) * AHEAD) as usize * channels;
        loop {
            {
                let state = lock(&self.state);
                if state.job != *job || state.samples.len() >= enough {
                    return;
                }
            }
            // Broken sound shouldn't stop the picture.
            let block = sound.next().ok().flatten();
            let mut state = lock(&self.state);
            if state.job != *job {
                return;
            }
            state.channels = channels;
            match block {
                Some(block) => state.samples.extend(block),
                None => {
                    state.audible = false;
                    drop(state);
                    self.playing = None;
                    return;
                }
            }
        }
    }
}

fn open(device: &cpal::Device, id: DeviceId, state: &Arc<Mutex<State>>) -> Option<Speakers> {
    let config: StreamConfig = device.default_output_config().ok()?.config();
    let (rate, outputs) = (config.sample_rate, usize::from(config.channels));
    let failed = Arc::new(Mutex::new(false));
    let (shared, trouble) = (state.clone(), failed.clone());
    let stream = device
        .build_output_stream::<f32, _, _>(
            config,
            move |out, info| speak(&mut lock(&shared), out, outputs, rate, latency(info)),
            move |_| *trouble.lock().unwrap_or_else(PoisonError::into_inner) = true,
            None,
        )
        .ok()?;
    Some(Speakers {
        device: id,
        stream,
        rate,
        failed,
    })
}

/// How long until what is written now is heard.
fn latency(info: &OutputCallbackInfo) -> Duration {
    let time = info.timestamp();
    time.playback.saturating_duration_since(time.callback)
}

/// Fills the speakers' buffer, and sets the clock by it.
fn speak(state: &mut State, out: &mut [f32], outputs: usize, rate: u32, latency: Duration) {
    out.fill(0.0);
    if !state.going || state.channels == 0 {
        return;
    }
    if state.audible || !state.samples.is_empty() {
        let next = state.from + state.played * 1_000_000 / i64::from(rate.max(1));
        state.clock = Some((next, Instant::now() + latency));
    }
    for frame in out.chunks_exact_mut(outputs.max(1)) {
        if state.samples.len() < state.channels {
            break;
        }
        let mut sample = || state.samples.pop_front().unwrap_or_default();
        let left = sample();
        let right = if state.channels > 1 { sample() } else { left };
        match frame {
            [only] => *only = (left + right) / 2.0,
            [first, second, ..] => (*first, *second) = (left, right),
            [] => {}
        }
        state.played += 1;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn playing(samples: usize) -> State {
        State {
            going: true,
            audible: true,
            channels: 1,
            samples: std::iter::repeat_n(0.5, samples).collect(),
            ..State::default()
        }
    }

    #[test]
    fn the_clock_follows_the_speakers() {
        let mut state = playing(1000);
        let mut out = [0.0; 960];
        let soon = Duration::from_millis(30);
        speak(&mut state, &mut out, 2, 48_000, soon);
        assert_eq!(out, [0.5; 960]);
        let (at, when) = state.clock.unwrap();
        assert_eq!(at, 0);
        assert!(when > Instant::now() + Duration::from_millis(20));
        speak(&mut state, &mut out, 2, 48_000, soon);
        assert_eq!(state.clock.unwrap().0, 10_000);
    }

    #[test]
    fn late_sound_holds_the_clock_and_finished_sound_lets_it_run() {
        let mut state = playing(0);
        let mut out = [1.0; 960];
        speak(&mut state, &mut out, 2, 48_000, Duration::ZERO);
        assert_eq!((state.played, out[0]), (0, 0.0));
        assert_eq!(state.clock.unwrap().0, 0);
        (state.audible, state.clock) = (false, None);
        speak(&mut state, &mut out, 2, 48_000, Duration::ZERO);
        assert!(state.clock.is_none(), "nothing sets the clock any more");
    }

    #[test]
    fn nothing_plays_before_go() {
        let mut state = playing(1000);
        state.going = false;
        let mut out = [1.0; 960];
        speak(&mut state, &mut out, 2, 48_000, Duration::ZERO);
        assert_eq!((out[0], state.samples.len()), (0.0, 1000));
        assert!(state.clock.is_none());
    }
}
