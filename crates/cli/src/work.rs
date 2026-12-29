//! One editing job from start to finish. The command line and the MCP server both run exactly this.

use crate::folders::shown;
use saycut_brain::{Brain, BrainError, default_threads, find_model};
use saycut_core::{Action, EditError, EditSpec, Edits, Micros, PastEnd};
use saycut_media::{Info, MediaError, Route, beside, best_decode, export, plan, probe};
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

const MOST_EDITS: usize = 200;
const BYTES_PER_MB: f64 = 1_048_576.0;

/// The model, loaded the first time something is asked in plain words.
#[derive(Default)]
pub struct Model(Mutex<Option<Arc<Brain>>>);

impl Model {
    pub fn load(&self) -> Result<Arc<Brain>, BrainError> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(brain) = &*slot {
            return Ok(brain.clone());
        }
        let brain = Arc::new(Brain::load(&find_model().ok_or(BrainError::MissingModel)?)?);
        *slot = Some(brain.clone());
        Ok(brain)
    }
}

pub enum Ask {
    Words(String),
    Edits(Vec<EditSpec>),
}

pub struct Job {
    pub input: PathBuf,
    pub ask: Ask,
    /// Beside the input when not given.
    pub output: Option<PathBuf>,
    pub dry_run: bool,
}

/// What `--json` prints and the `edit` tool returns.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    /// The real name of the saved file. Missing after a dry run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub applied: Vec<EditSpec>,
    /// Seconds.
    pub duration: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_size_mb: Option<f64>,
    /// `copied` and `smart_cut` keep the original quality.
    pub export: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_done: Vec<String>,
}

#[derive(Debug)]
pub enum Failure {
    /// Nothing in the request can be done to this video.
    Refused(String),
    Cancelled,
    /// The file, the disk or this computer got in the way.
    Failed(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) | Self::Failed(why) => f.write_str(why),
            Self::Cancelled => f.write_str("Cancelled. Nothing was saved."),
        }
    }
}

impl std::error::Error for Failure {}

impl From<MediaError> for Failure {
    fn from(error: MediaError) -> Self {
        match error {
            MediaError::Cancelled => Self::Cancelled,
            MediaError::Edit(error) => error.into(),
            _ => Self::Failed(error.to_string()),
        }
    }
}

impl From<EditError> for Failure {
    fn from(error: EditError) -> Self {
        Self::Refused(error.to_string())
    }
}

impl From<BrainError> for Failure {
    fn from(error: BrainError) -> Self {
        match error {
            BrainError::TooLong | BrainError::LongTime => Self::Refused(error.to_string()),
            BrainError::MissingModel | BrainError::Failed(_) => Self::Failed(error.to_string()),
        }
    }
}

pub fn run(
    job: &Job,
    model: &Model,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<Report, Failure> {
    // A bad file is found before the model loads.
    let info = probe(&job.input)?;
    let mut not_done = Vec::new();
    let applied = match &job.ask {
        Ask::Edits(specs) => specs.clone(),
        Ask::Words(request) => {
            let brain = model.load()?;
            let understood = brain.session(default_threads())?.ask(request)?.understood;
            if understood.edits.is_empty() {
                return Err(Failure::Refused(
                    "Can't do that one. Saycut can trim, cut, reframe, resize, turn, reverse, fade, compress, \
                     change speed or volume, make it black and white, and save a GIF or MP3."
                        .into(),
                ));
            }
            if understood.unsupported {
                not_done.push("Part of the request isn't something Saycut can do.".into());
            }
            understood.edits
        }
    };
    let edits = edited(&info, &applied)?;
    if job.dry_run {
        let plan = plan(&info, &edits)?;
        return Ok(Report {
            output: None,
            applied,
            duration: seconds(plan.duration),
            width: plan.size.map(|s| s.0),
            height: plan.size.map(|s| s.1),
            size_mb: None,
            estimated_size_mb: Some(megabytes(plan.bytes)),
            export: route_name(plan.route),
            not_done,
        });
    }
    let to = match &job.output {
        Some(to) => to.clone(),
        None => beside(&job.input, "mp4"),
    };
    let done = export(
        &info,
        &edits,
        &to,
        None,
        best_decode(&info),
        cancel,
        progress,
    )?;
    if let Some(limit) = done.missed_limit {
        not_done.push(format!(
            "Couldn't get under {} MB without cutting something.",
            megabytes(limit)
        ));
    }
    Ok(Report {
        output: Some(shown(&std::path::absolute(&done.path).unwrap_or(done.path))),
        applied,
        duration: seconds(done.duration),
        width: done.size.map(|s| s.0),
        height: done.size.map(|s| s.1),
        size_mb: Some(megabytes(done.bytes)),
        estimated_size_mb: None,
        export: route_name(done.route),
        not_done,
    })
}

/// All of the edits at once, so every time in them is about the original video.
pub fn edited(info: &Info, specs: &[EditSpec]) -> Result<Edits, Failure> {
    if specs.len() > MOST_EDITS {
        return Err(Failure::Refused(format!(
            "That's {} edits. {MOST_EDITS} is the most at once.",
            specs.len()
        )));
    }
    let check = |(i, spec): (usize, &EditSpec)| {
        Action::try_from(spec).map_err(|why| Failure::Refused(format!("Edit {}: {why}", i + 1)))
    };
    let actions = specs
        .iter()
        .enumerate()
        .map(check)
        .collect::<Result<Vec<_>, _>>()?;
    let mut edits = Edits::new(info.source());
    edits.apply(&actions, PastEnd::Refuse)?;
    Ok(edits)
}

pub fn open(path: &Path) -> Result<Info, Failure> {
    Ok(probe(path)?)
}

/// To a thousandth, which is exact enough to cut on a keyframe.
pub fn seconds(time: Micros) -> f64 {
    (time as f64 / 1000.0).round() / 1000.0
}

/// To a hundredth, but never 0 for a file that has something in it.
pub fn megabytes(bytes: u64) -> f64 {
    ((bytes as f64 / BYTES_PER_MB * 100.0).round() / 100.0).max(0.01)
}

fn route_name(route: Route) -> &'static str {
    match route {
        Route::Copy => "copied",
        Route::SmartCut => "smart_cut",
        Route::Encode => "encoded",
        Route::SoundOnly => "sound_only",
    }
}
