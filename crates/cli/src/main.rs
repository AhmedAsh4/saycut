mod bench;
mod save;
mod score;

use saycut_brain::{Brain, BrainError, default_threads, find_model};
use std::process::ExitCode;

const USAGE: &str = "usage:
  saycut <video> \"<request>\" [-o <file>]   edit a video and save the result
  saycut understand \"<request>\"   show the edits a request turns into
  saycut score <requests.jsonl> [threads]   run the model against known answers
  saycut bench <video>   measure speed on this computer";

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string());
    let Ok(args) = args.collect::<Result<Vec<String>, _>>() else {
        eprintln!("That name has characters Windows itself can't read. Rename the file first.");
        return ExitCode::from(2);
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["understand", request] => explain(request),
        ["score", path] => score::run(path, None),
        ["score", path, threads] => score::run(path, Some(threads)),
        ["bench", video] => bench::run(video),
        [video, request] => save::run(video, request, None),
        [video, request, "-o", to] => save::run(video, request, Some(to)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

type Outcome = Result<bool, Box<dyn std::error::Error>>;

fn load() -> Result<Brain, BrainError> {
    Brain::load(&find_model().ok_or(BrainError::MissingModel)?)
}

fn explain(request: &str) -> Outcome {
    let brain = load()?;
    let answer = brain.session(default_threads())?.ask(request)?;
    let result = serde_json::json!({
        "edits": answer.understood.edits,
        "unsupported": answer.understood.unsupported,
    });
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(true)
}
