//! The budgets from the plan, measured on a real video. Grows with the app.

use crate::Outcome;
use saycut_core::{Action, Edits, Effect, Micros, PastEnd, TrimMode};
use saycut_media::{Decode, Info, Route, VideoReader, export, look, probe};
use saycut_render::{Gpu, Renderer, TargetKind};
use std::error::Error;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const SEEKS: i64 = 40;

fn row(name: &str, value: String, budget: &str) {
    println!("{name:<34} {value:>22}   {budget}");
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

pub fn run(path: &str) -> Outcome {
    let path = Path::new(path);
    let started = Instant::now();
    let info = probe(path)?;
    let keyframes = info.keyframes()?;
    row("inspect", format!("{:.0} ms", ms(started)), "under 100 ms");
    println!(
        "  {}x{} {} at {:.2} fps, {:.0} s, {:.0} MB, {} keyframes",
        info.width,
        info.height,
        info.video_codec,
        info.fps,
        info.duration as f64 / 1e6,
        info.bytes as f64 / 1_048_576.0,
        keyframes.len()
    );
    let started = Instant::now();
    let gpu = Gpu::headless()?;
    row(
        "graphics card ready",
        format!("{:.0} ms", ms(started)),
        gpu.name.as_str(),
    );
    for decode in [Decode::Hardware, Decode::Software] {
        frames(path, &gpu, decode)?;
    }
    for decode in [Decode::Hardware, Decode::Software] {
        let bw = save(&info, &gpu, decode, Action::Effect(Effect::BlackAndWhite))?;
        row(
            &format!("encode, {decode:?} decoding"),
            bw,
            "at least 8x real time",
        );
    }
    if let Some(at) = keyframes.iter().copied().find(|t| *t > 0) {
        let copy = save(
            &info,
            &gpu,
            Decode::Hardware,
            Action::Trim {
                mode: TrimMode::RemoveStart,
                time: at,
            },
        )?;
        row("copy", copy, "as fast as the disk");
    }
    Ok(true)
}

/// Opening to the first drawn frame, then jumping around.
fn frames(path: &Path, gpu: &Gpu, decode: Decode) -> Result<(), Box<dyn Error>> {
    let mut renderer = Renderer::new(gpu);
    let started = Instant::now();
    let info = probe(path)?;
    let output = Edits::new(info.source()).output(1.0)?;
    let mut target = renderer.target(TargetKind::Rgba, output.frame.canvas);
    let mut reader = VideoReader::open(&info, decode)?;
    let mut show = |time: Micros| -> Result<f64, Box<dyn Error>> {
        let started = Instant::now();
        let frame = reader.at(time)?.ok_or("no frame")?;
        let decoded = ms(started);
        renderer.upload(&frame.planes(info.stored).ok_or("a layout we can't draw")?);
        renderer.draw(&look(&output, time), &mut target)?;
        // Reading back waits for the card, so the frame has really been drawn.
        renderer.read(&mut target, |_| ())?;
        Ok(decoded)
    };
    show(0)?;
    row(
        &format!("open to first frame, {decode:?}"),
        format!("{:.0} ms", ms(started)),
        "under 150 ms",
    );
    let (mut times, mut decoding) = (Vec::new(), Vec::new());
    for i in 0..SEEKS {
        // Spread over the video without a pattern.
        let time = info.duration / SEEKS * (i * 17 % SEEKS) + info.duration / SEEKS / 2;
        let started = Instant::now();
        decoding.push(show(time)?);
        times.push(ms(started));
    }
    times.sort_by(f64::total_cmp);
    decoding.sort_by(f64::total_cmp);
    let (middle, worst) = (times[times.len() / 2], times[times.len() - 1]);
    row(
        &format!("seek, {:?}", reader.decode()),
        format!("{middle:.0} ms, worst {worst:.0} ms"),
        "under 50 ms",
    );
    row(
        "  of which finding and decoding",
        format!("{:.0} ms", decoding[decoding.len() / 2]),
        "",
    );
    Ok(())
}

/// Saves into the temporary folder and removes it again.
fn save(info: &Info, gpu: &Gpu, decode: Decode, action: Action) -> Result<String, Box<dyn Error>> {
    let mut edits = Edits::new(info.source());
    edits.apply(&[action], PastEnd::Refuse)?;
    let to = std::env::temp_dir().join(format!("saycut-bench-{}.mp4", std::process::id()));
    let started = Instant::now();
    let done = export(
        info,
        &edits,
        &to,
        Some(gpu),
        decode,
        &AtomicBool::new(false),
        &mut |_| {},
    )?;
    let seconds = started.elapsed().as_secs_f64();
    std::fs::remove_file(&done.path)?;
    Ok(match done.route {
        Route::Copy => format!("{:.0} MB/s", done.bytes as f64 / 1_048_576.0 / seconds),
        _ => format!(
            "{:.1}x, {}",
            done.duration as f64 / 1e6 / seconds,
            done.encoder.unwrap_or("none")
        ),
    })
}
