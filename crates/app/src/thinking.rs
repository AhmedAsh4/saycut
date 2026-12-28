//! The model's own thread. It loads once the window is up, and answers one request at a time.

use crate::news::{News, Post};
use saycut_brain::{Brain, BrainError, Session, default_threads, find_model};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

/// Requests typed faster than they are answered wait here.
const QUEUE: usize = 8;

pub struct Request {
    pub file: u64,
    pub text: String,
}

pub fn start(post: Post) -> SyncSender<Request> {
    let (requests, inbox) = sync_channel(QUEUE);
    thread::spawn(move || {
        if let Err(error) = answer(&inbox, &post) {
            // The model never started. Every request says why.
            for request in inbox {
                reply(&post, request, Err(copy(&error)));
            }
        }
    });
    requests
}

fn answer(inbox: &Receiver<Request>, post: &Post) -> Result<(), BrainError> {
    let brain = Brain::load(&find_model().ok_or(BrainError::MissingModel)?)?;
    let mut session: Session<'_> = brain.session(default_threads())?;
    // The first answer reads the model from disk, so nobody should be waiting for it.
    session.ask("mute it")?;
    for request in inbox {
        let answer = session.ask(&request.text).map(|answer| answer.understood);
        reply(post, request, answer);
    }
    Ok(())
}

fn reply(post: &Post, request: Request, answer: Result<saycut_core::Understood, BrainError>) {
    post.send(News::Understood {
        file: request.file,
        request: request.text,
        answer,
    });
}

fn copy(error: &BrainError) -> BrainError {
    match error {
        BrainError::MissingModel => BrainError::MissingModel,
        BrainError::TooLong => BrainError::TooLong,
        BrainError::LongTime => BrainError::LongTime,
        BrainError::Failed(why) => BrainError::Failed(why.clone()),
    }
}
