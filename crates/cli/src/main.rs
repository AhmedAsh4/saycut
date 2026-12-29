mod bench;
mod folders;
mod mcp;
mod save;
mod score;
mod tools;
mod window;
mod work;

use std::process::ExitCode;

const USAGE: &str = "usage:
  saycut <video> \"<request>\" [-o <file>] [--json]   edit a video and save the result
  saycut mcp [--allow <folder>]...   serve AI agents over stdin and stdout
  saycut understand \"<request>\"   show the edits a request turns into
  saycut score <requests.jsonl> [threads]   run the model against known answers
  saycut bench <video>   measure speed on this computer

Nothing is ever overwritten: a name that is taken gets a number, and the real name is printed.
With --json, stdout is one JSON object and everything else goes to stderr.

exit codes:
  0  everything asked for was done
  1  the file, the disk or this computer got in the way
  2  the command was written wrong
  3  the request can't be done, so nothing was saved
  4  saved, but part of the request couldn't be done
  130  cancelled with Ctrl+C, nothing saved";

/// Documented in `USAGE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Done = 0,
    Failed = 1,
    Usage = 2,
    Refused = 3,
    Partly = 4,
    Cancelled = 130,
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit as u8)
    }
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string());
    let Ok(args) = args.collect::<Result<Vec<String>, _>>() else {
        let why = "That name has characters Windows itself can't read. Rename the file first.";
        eprintln!("{why}");
        if std::env::args_os().any(|arg| arg == "--json") {
            println!("{}", save::error_json(why));
        }
        return Exit::Usage.into();
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["understand", request] => explain(request),
        ["score", path] => score::run(path, None),
        ["score", path, threads] => score::run(path, Some(threads)),
        ["bench", video] => bench::run(video),
        ["mcp", ref rest @ ..] => return mcp::run(rest).into(),
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return Exit::Done.into();
        }
        ref rest => {
            return match save::Order::read(rest) {
                Some(order) => save::run(order),
                None => wrong_usage(rest.contains(&"--json")),
            }
            .into();
        }
    };
    match result {
        Ok(true) => Exit::Done.into(),
        Ok(false) => Exit::Failed.into(),
        Err(error) => {
            eprintln!("{error}");
            Exit::Failed.into()
        }
    }
}

fn wrong_usage(json: bool) -> Exit {
    eprintln!("{USAGE}");
    if json {
        println!(
            "{}",
            save::error_json("Expected: saycut <video> \"<request>\" [-o <file>] --json")
        );
    }
    Exit::Usage
}

type Outcome = Result<bool, Box<dyn std::error::Error>>;

fn explain(request: &str) -> Outcome {
    let brain = work::Model::default().load()?;
    let answer = brain
        .session(saycut_brain::default_threads())?
        .ask(request)?;
    let result = serde_json::json!({
        "edits": answer.understood.edits,
        "unsupported": answer.understood.unsupported,
    });
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(true)
}
