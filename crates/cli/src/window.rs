//! The Saycut window, started from here. It is a program of its own beside this one.

use crate::folders::shown;
use crate::work::Failure;
use saycut_core::EditSpec;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

/// Long enough for a slow disk and a cold start.
const LONGEST_WAIT: Duration = Duration::from_secs(20);
const CHECK: Duration = Duration::from_millis(50);

pub fn program() -> Option<PathBuf> {
    let name = format!("saycut-app{}", std::env::consts::EXE_SUFFIX);
    let program = std::env::current_exe().ok()?.with_file_name(name);
    program.is_file().then_some(program)
}

#[derive(Deserialize)]
struct Answer {
    error: Option<String>,
}

/// Opens a window with this video and these edits, and waits until it says that they are on screen. The window
/// then lives on by itself. What to open goes over its stdin, never on its command line.
pub fn show(video: &Path, edits: &[EditSpec], cancel: &AtomicBool) -> Result<(), Failure> {
    let failed = |why: String| Failure::Failed(why);
    let program = program()
        .ok_or_else(|| failed("The Saycut window isn't installed next to this program.".into()))?;
    let mut command = Command::new(program);
    command
        .env("SAYCUT_HANDED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apart(&mut command);
    let mut window = command
        .spawn()
        .map_err(|why| failed(format!("Couldn't start the Saycut window: {why}.")))?;
    let result = hand_over(&mut window, video, edits, cancel);
    if result.is_err() {
        // Nobody asked to see a window that didn't get its video.
        let _ = window.kill();
    }
    // Some systems keep a closed program around until somebody has waited for it.
    thread::spawn(move || window.wait());
    result
}

fn hand_over(
    window: &mut Child,
    video: &Path,
    edits: &[EditSpec],
    cancel: &AtomicBool,
) -> Result<(), Failure> {
    let silent = || Failure::Failed("The Saycut window didn't open.".into());
    let letter = serde_json::json!({ "path": shown(video), "edits": edits });
    let mut to = window.stdin.take().ok_or_else(silent)?;
    writeln!(to, "{letter}").map_err(|_| silent())?;
    drop(to);
    let from = window.stdout.take().ok_or_else(silent)?;
    let (sender, answer) = channel();
    thread::spawn(move || {
        let mut line = String::new();
        // An empty line says that it closed.
        let _ = BufReader::new(from).read_line(&mut line);
        let _ = sender.send(line);
    });
    let started = Instant::now();
    let line = loop {
        match answer.recv_timeout(CHECK) {
            Ok(line) => break line,
            Err(RecvTimeoutError::Disconnected) => return Err(silent()),
            Err(RecvTimeoutError::Timeout) if cancel.load(Ordering::Relaxed) => {
                return Err(Failure::Cancelled);
            }
            Err(RecvTimeoutError::Timeout) if started.elapsed() > LONGEST_WAIT => {
                return Err(silent());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    };
    let answer: Answer = serde_json::from_str(&line).map_err(|_| silent())?;
    answer.error.map_or(Ok(()), |why| Err(Failure::Failed(why)))
}

/// Ctrl+C for the agent isn't for the window.
fn apart(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}
