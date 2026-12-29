//! A video and edits from an agent, through `open_in_app`. They come over stdin, so that nothing an agent writes is
//! ever part of a command line, and one line goes back over stdout.

use crate::news::{News, Post};
use saycut_core::{Action, EditSpec};
use serde::Deserialize;
use std::io::{Write, stdin, stdout};
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;

/// Set by `saycut mcp` when it starts the window.
const EXPECTED: &str = "SAYCUT_HANDED";

#[derive(Deserialize)]
struct Letter {
    path: PathBuf,
    edits: Vec<EditSpec>,
}

pub struct Handed {
    pub path: PathBuf,
    pub edits: Vec<Action>,
    result: SyncSender<Option<String>>,
}

impl Handed {
    /// Tells the agent that the video is on screen, or why it isn't.
    pub fn answer(self, trouble: Option<String>) {
        // Nobody waits for it any more if the window is closing.
        let _ = self.result.try_send(trouble);
    }
}

pub fn is_expected() -> bool {
    std::env::var_os(EXPECTED).is_some()
}

pub fn listen(post: Post) {
    thread::spawn(move || {
        let trouble = match read() {
            Ok((path, edits)) => {
                let (result, answer) = sync_channel(1);
                post.send(News::Handed(Handed {
                    path,
                    edits,
                    result,
                }));
                match answer.recv() {
                    Ok(trouble) => trouble,
                    Err(_) => Some("Something else was opened first.".into()),
                }
            }
            Err(why) => Some(why),
        };
        let line = serde_json::json!({ "error": trouble });
        // The agent may be gone by now. The window isn't.
        let _ = writeln!(stdout(), "{line}").and_then(|()| stdout().flush());
    });
}

fn read() -> Result<(PathBuf, Vec<Action>), String> {
    let mut line = String::new();
    stdin()
        .read_line(&mut line)
        .map_err(|why| why.to_string())?;
    let letter: Letter = serde_json::from_str(&line).map_err(|why| why.to_string())?;
    let edits = letter.edits.iter().map(Action::try_from);
    let edits = edits
        .collect::<Result<_, _>>()
        .map_err(|why| why.to_string())?;
    Ok((letter.path, edits))
}
