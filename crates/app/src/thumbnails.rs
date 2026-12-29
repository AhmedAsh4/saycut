//! Small pictures for the filmstrip. Only keyframes, only the ones on screen, and each one once.

use crate::canvas::Canvas;
use crate::latest::Latest;
use crate::news::{News, Post};
use eframe::egui_wgpu::RenderState;
use saycut_core::{Edits, Micros, Output, Rect};
use saycut_media::{Decode, Info, MediaError, VideoReader, look};
use saycut_render::{Gpu, Renderer};
use std::sync::Arc;
use std::thread;

pub struct Wanted {
    pub file: u64,
    pub info: Info,
    /// Moments of the original, already moved to keyframes when those are known.
    pub times: Vec<Micros>,
    /// In real pixels.
    pub size: (u32, u32),
}

pub fn start(gpu: Gpu, window: RenderState, post: Post) -> Arc<Latest<Wanted>> {
    let wanted = Arc::new(Latest::default());
    let inbox = wanted.clone();
    thread::spawn(move || {
        let mut renderer = Renderer::new(&gpu);
        let mut listed = None;
        loop {
            let job: Wanted = inbox.wait();
            if listed != Some(job.file) {
                listed = Some(job.file);
                // Without a list, every place in the strip gets its own picture. Only slower.
                let times = job.info.keyframes().unwrap_or_default();
                post.send(News::Keyframes {
                    file: job.file,
                    times,
                });
                continue;
            }
            // A picture that can't be made leaves its place empty. The preview says what is wrong.
            let _ = draw(&job, &inbox, &mut renderer, &window, &post);
        }
    });
    wanted
}

/// Stops early when newer places are wanted. The decoder goes away with the job, and its memory with it.
fn draw(
    job: &Wanted,
    inbox: &Latest<Wanted>,
    renderer: &mut Renderer,
    window: &RenderState,
    post: &Post,
) -> Result<(), MediaError> {
    let output = small(&job.info, job.size)?;
    let mut reader = VideoReader::open(
        &job.info,
        if std::env::var("SAYCUT_OLD").is_ok_and(|old| old.contains("thumbs")) {
            Decode::Software
        } else {
            Decode::Slim
        },
    )?;
    for &time in &job.times {
        if inbox.is_waiting() {
            break;
        }
        let Ok(Some(frame)) = reader.keyframe(time) else {
            continue;
        };
        let planes = frame
            .planes(job.info.stored)
            .ok_or(MediaError::UnknownCodec)?;
        renderer.upload(&planes);
        let canvas = Canvas::new(renderer, window, job.size);
        renderer.show(&look(&output, 0), &canvas.view)?;
        post.send(News::Thumbnail {
            file: job.file,
            time,
            canvas: Arc::new(canvas),
        });
    }
    Ok(())
}

/// The whole height or width of the original, cropped to the shape of its place.
fn small(info: &Info, size: (u32, u32)) -> Result<Output, MediaError> {
    let output = Edits::new(info.source()).output(1.0)?;
    let shape = |(w, h): (u32, u32)| f64::from(w) / f64::from(h.max(1));
    let wider = shape((info.width, info.height)) / shape(size);
    let (width, height) = (1.0 / wider.max(1.0), wider.min(1.0));
    let mut frame = output.frame;
    frame.crop = Rect {
        x: (1.0 - width) / 2.0,
        y: (1.0 - height) / 2.0,
        width,
        height,
    };
    (frame.picture, frame.canvas) = (size, size);
    Ok(Output { frame, ..output })
}
