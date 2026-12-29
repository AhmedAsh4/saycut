//! The budgets from the plan, measured on a real video. Grows with the app.

use crate::Outcome;
use saycut_core::{Action, Edits, Effect, Micros, PastEnd, TrimMode};
use saycut_media::{Decode, Info, Route, VideoReader, export, look, plan, probe};
use saycut_render::{Gpu, Renderer, TargetKind};
use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SEEKS: i64 = 40;
const STARTS: usize = 11;
const HELLO: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"bench","version":"1"}}}"#;

fn row(name: &str, value: String, budget: &str) {
    println!("{name:<34} {value:>22}   {budget}");
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

pub fn run(path: &str) -> Outcome {
    let path = Path::new(path);
    app(path)?;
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
    planning(path)?;
    server()?;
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

/// What an agent's `dry_run` waits for, for a cut that isn't on a keyframe.
fn planning(path: &Path) -> Outcome {
    let started = Instant::now();
    let info = probe(path)?;
    let mut edits = Edits::new(info.source());
    let cut = Action::Trim {
        mode: TrimMode::RemoveStart,
        time: info.duration / 3 + 12_345,
    };
    edits.apply(&[cut], PastEnd::Refuse)?;
    plan(&info, &edits)?;
    row("dry_run", format!("{:.0} ms", ms(started)), "under 100 ms");
    Ok(true)
}

/// From starting `saycut mcp` to its first answer.
fn server() -> Outcome {
    let mut times = Vec::new();
    for _ in 0..STARTS {
        let started = Instant::now();
        let mut server = Command::new(std::env::current_exe()?)
            .args(["mcp", "--allow", "."])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (Some(mut ask), Some(answer)) = (server.stdin.take(), server.stdout.take()) else {
            return Err("no way to talk to the server".into());
        };
        writeln!(ask, "{HELLO}")?;
        BufReader::new(answer).read_line(&mut String::new())?;
        times.push(ms(started));
        drop(ask);
        server.wait()?;
    }
    times.sort_by(f64::total_cmp);
    row(
        "agent server start",
        format!(
            "{:.0} ms, worst {:.0} ms",
            times[times.len() / 2],
            times[times.len() - 1]
        ),
        "under 100 ms",
    );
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
        renderer.upload(&frame.planes(info.stored).ok_or("a layout we can't draw")?)?;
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

/// The window itself: it drives itself through the same steps a person would and prints one line for each.
fn app(video: &Path) -> Result<(), Box<dyn Error>> {
    let Some(program) = crate::window::program() else {
        println!("The app isn't next to this program, so it isn't measured.");
        return Ok(());
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let mut window = Command::new(program)
        .arg(video)
        .env("SAYCUT_BENCH", now.as_micros().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let output = window.stdout.take().ok_or("no output")?;
    let mut answer = window.stdin.take().ok_or("no input")?;
    let mut resting = None;
    for line in BufReader::new(output).lines() {
        let line = line?;
        let parts: Vec<&str> = line.split('\t').collect();
        match parts[..] {
            ["launch", ms] => row("launch to window", format!("{ms} ms"), "under 300 ms"),
            ["open", ms] => row("open to first frame", format!("{ms} ms"), "under 150 ms"),
            ["edit", middle, worst] => row(
                "Enter to edit visible",
                format!("{middle} ms, worst {worst} ms"),
                "under 200 ms",
            ),
            ["seek", middle, worst] => row(
                "seek to frame",
                format!("{middle} ms, worst {worst} ms"),
                "under 50 ms",
            ),
            ["reopen", ms] => row("seek after a rest", format!("{ms} ms"), "under 50 ms"),
            ["trouble", why] => println!("Went wrong: {why}"),
            ["play", dropped, there, seconds] => row(
                "dropped frames",
                format!("{dropped} of {there} in {seconds} s"),
                "none in 60 s of 4K60",
            ),
            ["ignored", what] => println!("Ignored {what}."),
            ["memory", when] => {
                if let Some([_, own, loaded]) = usage(window.id()) {
                    row(
                        &format!("memory, {when}"),
                        format!("{own:.0} own, {loaded:.0} MB loaded"),
                        "under 350 MB",
                    );
                }
                writeln!(answer)?;
            }
            ["rest"] => resting = usage(window.id()).map(|used| (used, Instant::now())),
            ["rested", how, frames] => {
                if let (Some((before, since)), Some(after)) = (resting, usage(window.id())) {
                    let share = (after[0] - before[0]) / since.elapsed().as_secs_f64() * 100.0;
                    row(
                        &format!("idle processor, {how}"),
                        format!("{share:.2}%, {frames} frames"),
                        "under 0.5% of a core",
                    );
                }
                writeln!(answer)?;
            }
            _ => {}
        }
    }
    let ended = window.wait()?;
    if !ended.success() {
        println!("The app stopped before it was done: {ended}");
    }
    Ok(())
}

/// Processor seconds so far, then megabytes of memory: this program's alone, and all it has loaded, which includes
/// the model's file and libraries.
#[cfg(windows)]
fn usage(id: u32) -> Option<[f64; 3]> {
    let ask = format!(
        "$p = Get-Process -Id {id}; [string]::Format([cultureinfo]::InvariantCulture, '{{0}} {{1}} {{2}}', $p.CPU, ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB))"
    );
    let windows = std::env::var_os("WINDIR")?;
    let shell = Path::new(&windows).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let shell = Command::new(shell)
        .args(["-NoProfile", "-Command", &ask])
        .output()
        .ok()?;
    let text = String::from_utf8(shell.stdout).ok()?;
    let numbers: Result<Vec<f64>, _> = text.split_whitespace().map(str::parse).collect();
    numbers.ok()?.try_into().ok()
}

#[cfg(not(windows))]
fn usage(id: u32) -> Option<[f64; 3]> {
    // The kernel counts time in hundredths of a second for programs, whatever it uses itself.
    const TICKS: f64 = 100.0;
    let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The program's name comes first and can hold anything.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<f64>().ok()? + fields.get(12)?.parse::<f64>().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{id}/status")).ok()?;
    let size = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<f64>().ok()
    };
    Some([
        ticks / TICKS,
        size("RssAnon:")? / 1024.0,
        size("VmRSS:")? / 1024.0,
    ])
}
