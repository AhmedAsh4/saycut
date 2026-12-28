//! Faster or slower sound at the same pitch. Short overlapping pieces are taken from around the right place in
//! the source, each nudged to where it continues the last one best (WSOLA). FFmpeg's `atempo` does the same but
//! wanders by up to 90 ms on slow videos. Here the nudge has a limit, so sound can't leave the picture.

/// Half of a piece. Pieces overlap by this much.
const HOP_SECONDS: f64 = 0.010;
/// Far enough to line up with a deep voice.
const NUDGE_SECONDS: f64 = 0.0075;
/// No sound ends up further than this from its place in the finished video.
const WORST_SECONDS: f64 = 0.015;
/// The search looks at every sixth place first, then around the best.
const COARSE: i64 = 6;
/// Prefers the exact place when others are no better, as in silence.
const PULL: f32 = 0.05;

/// Above twice the speed, pieces no longer touch in the source and short sounds would fall between them and
/// vanish. So bigger changes go in steps.
pub(crate) struct Tempo {
    steps: Vec<Step>,
}

impl Tempo {
    pub fn new(factor: f64, rate: u32, channels: usize) -> Self {
        let steps = factor.log2().ceil().max(1.0);
        let step = || Step::new(factor.powf(1.0 / steps), rate, channels);
        Self {
            steps: std::iter::repeat_with(step).take(steps as usize).collect(),
        }
    }

    /// Takes the next samples and gives back whatever is ready. After the `last` ones comes the rest.
    pub fn change(&mut self, samples: Vec<f32>, last: bool) -> Vec<f32> {
        self.steps
            .iter_mut()
            .fold(samples, |samples, step| step.change(&samples, last))
    }
}

struct Step {
    factor: f64,
    channels: usize,
    hop: i64,
    nudge: i64,
    /// Source samples still needed. `start` is the time of the first one, in samples.
    input: Vec<f32>,
    start: i64,
    /// How many pieces are done, and the middle of the last one.
    pieces: i64,
    last: i64,
    /// The fading half of the last piece.
    tail: Vec<f32>,
    fade: Vec<f32>,
    ended: bool,
}

impl Step {
    fn new(factor: f64, rate: u32, channels: usize) -> Self {
        let samples = |seconds: f64| (seconds * f64::from(rate)).round() as i64;
        let hop = samples(HOP_SECONDS);
        let nudge = samples(NUDGE_SECONDS.min(WORST_SECONDS * factor));
        let before = hop + nudge;
        Self {
            factor,
            channels,
            hop,
            nudge,
            input: vec![0.0; before as usize * channels],
            start: -before,
            pieces: 0,
            last: 0,
            tail: vec![0.0; hop as usize * channels],
            fade: (0..hop)
                .map(|i| {
                    (0.5 - 0.5 * (std::f64::consts::PI * (i as f64 + 0.5) / hop as f64).cos())
                        as f32
                })
                .collect(),
            ended: false,
        }
    }

    fn change(&mut self, samples: &[f32], last: bool) -> Vec<f32> {
        self.input.extend(samples);
        if last && !self.ended {
            self.ended = true;
            let after = 2 * (self.hop + self.nudge) as usize * self.channels;
            self.input.resize(self.input.len() + after, 0.0);
        }
        let mut out = Vec::new();
        loop {
            let exact = self.exact(self.pieces);
            let have = self.start + (self.input.len() / self.channels) as i64;
            if exact + self.nudge + self.hop > have {
                return out;
            }
            let middle = if self.pieces == 0 {
                exact
            } else {
                self.best(exact)
            };
            // Half a piece comes before the start, where there is nothing to hear.
            if self.pieces > 0 {
                let rising = self.half(middle - self.hop);
                for (i, (old, new)) in self.tail.iter().zip(rising).enumerate() {
                    let fade = self.fade[i / self.channels];
                    out.push(old * (1.0 - fade) + new * fade);
                }
            }
            self.tail = self.half(middle).to_vec();
            self.last = middle;
            self.pieces += 1;
            let needed = middle.min(self.exact(self.pieces) - self.nudge - self.hop);
            let done = (needed - self.start).max(0) as usize * self.channels;
            self.input.drain(..done.min(self.input.len()));
            self.start += (done / self.channels) as i64;
        }
    }

    /// The source sample that belongs in the middle of a piece.
    fn exact(&self, piece: i64) -> i64 {
        ((piece * self.hop) as f64 * self.factor).round() as i64
    }

    /// Half a piece of source from a time on.
    fn half(&self, from: i64) -> &[f32] {
        let at = (from - self.start) as usize * self.channels;
        &self.input[at..at + self.hop as usize * self.channels]
    }

    /// The place near `exact` that carries on best from the last piece.
    fn best(&self, exact: i64) -> i64 {
        let wanted = self.half(self.last);
        let score = |nudge: i64| {
            let found = self.half(exact + nudge - self.hop);
            let (mut both, mut a, mut b) = (0.0_f32, 0.0_f32, 0.0_f32);
            for (x, y) in wanted.iter().zip(found) {
                both += x * y;
                a += x * x;
                b += y * y;
            }
            both / (a * b).sqrt().max(1e-9) - PULL * nudge.abs() as f32 / self.nudge.max(1) as f32
        };
        let pick = |from: i64, to: i64, step: usize| {
            (from.max(-self.nudge)..=to.min(self.nudge))
                .step_by(step)
                .map(|nudge| (nudge, score(nudge)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(0, |found| found.0)
        };
        let steps = self.nudge / COARSE * COARSE;
        let near = pick(-steps, steps, COARSE as usize);
        exact + pick(near - COARSE + 1, near + COARSE - 1, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn change(input: &[f32], factor: f64, channels: usize) -> Vec<f32> {
        let mut tempo = Tempo::new(factor, RATE, channels);
        let mut out: Vec<f32> = input
            .chunks(1000 * channels)
            .flat_map(|c| tempo.change(c.to_vec(), false))
            .collect();
        out.extend(tempo.change(Vec::new(), true));
        assert!(tempo.change(Vec::new(), true).is_empty());
        out
    }

    #[test]
    fn length_changes_and_pitch_and_loudness_do_not() {
        let tone: Vec<f32> = (0..RATE)
            .map(|i| (i as f32 / RATE as f32 * 220.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        for factor in [0.25, 0.5, 0.9, 1.1, 2.0, 4.0] {
            let out = change(&tone, factor, 1);
            let want = f64::from(RATE) / factor;
            assert!(
                (out.len() as f64 - want).abs() < 2500.0,
                "{factor}: {} samples, wanted {want}",
                out.len()
            );
            let middle = &out[out.len() / 4..out.len() * 3 / 4];
            let crossings = middle
                .windows(2)
                .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
                .count() as f64;
            let pitch = crossings / (middle.len() as f64 / f64::from(RATE));
            assert!((pitch - 220.0).abs() < 8.0, "{factor}: {pitch} Hz");
            let loud = (middle.iter().map(|s| s * s).sum::<f32>() / middle.len() as f32).sqrt();
            assert!((loud - 0.3535).abs() < 0.03, "{factor}: {loud}");
        }
    }

    #[test]
    fn channels_stay_apart() {
        let input: Vec<f32> = (0..RATE)
            .flat_map(|i| [(i as f32 * 0.03).sin(), 0.0])
            .collect();
        let out = change(&input, 1.3, 2);
        assert!(out.chunks(2).all(|s| s[1] == 0.0));
        assert!(out.chunks(2).any(|s| s[0].abs() > 0.9));
    }
}
