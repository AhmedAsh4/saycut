//! Pieces used in more than one place.

use crate::theme::{Palette, Weight};
use eframe::egui::{
    Align2, Color32, CornerRadius, Galley, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, epaint::RectShape, epaint::text::LayoutJob, epaint::text::TextFormat,
    epaint::text::TextWrapping, pos2,
};
use std::borrow::Cow;
use std::sync::Arc;
use unicode_bidi::{BidiInfo, Level};

/// Colours fade this fast. Nothing moves, so there is nothing to turn off for people who prefer less motion.
const FADE: f32 = 0.12;

/// Somewhere to click, with a name for people who can't see it.
pub fn press(ui: &Ui, rect: Rect, id: &str, name: &str, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(id), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    response
}

/// Words that are only painted, for people who can't see them. `news` is read out when it changes.
pub fn say(ui: &Ui, rect: Rect, id: &str, text: &str, news: bool) {
    let response = ui.interact(rect, ui.scope_id().with(id), Sense::empty());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if news {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_live(eframe::egui::accesskit::Live::Polite);
        });
    }
}

/// Shows where the keyboard is.
pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: f32, colour: Color32) {
    if response.has_focus() {
        let ring = rect.expand(3.0);
        let stroke = Stroke::new(2.0, colour);
        ui.painter()
            .rect_stroke(ring, corners(radius + 3.0), stroke, StrokeKind::Inside);
    }
}

pub fn corners(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.min(255.0) as u8)
}

/// `from` normally, `to` under the mouse.
pub fn hover(ui: &Ui, response: &Response, from: Color32, to: Color32) -> Color32 {
    let over = response.enabled() && response.hovered();
    let part = ui.ctx().animate_bool_with_time(response.id, over, FADE);
    from.lerp_to_gamma(to, part)
}

/// The painter joins and orders the letters of an Arabic or Hebrew word, but puts the words themselves from left to
/// right. This puts them in the order they are read.
fn as_painted(text: &str) -> Cow<'_, str> {
    let info = BidiInfo::new(text, Some(Level::ltr()));
    if !info.has_rtl() {
        return Cow::Borrowed(text);
    }
    let mut painted = String::with_capacity(text.len());
    for paragraph in &info.paragraphs {
        let (levels, runs) = info.visual_runs(paragraph, paragraph.range.clone());
        for run in runs {
            let part = text.get(run.clone()).unwrap_or_default();
            if levels.get(run.start).is_some_and(Level::is_rtl) {
                let words: Vec<&str> = part.split(' ').rev().collect();
                painted.push_str(&words.join(" "));
            } else {
                painted.push_str(part);
            }
        }
    }
    Cow::Owned(painted)
}

pub fn line(ui: &Ui, text: &str, weight: Weight, size: f32, colour: Color32) -> Arc<Galley> {
    let font = weight.size(size);
    ui.painter()
        .layout_no_wrap(as_painted(text).into_owned(), font, colour)
}

/// One line that ends in dots when it doesn't fit.
pub fn short_line(ui: &Ui, text: &str, size: f32, colour: Color32, width: f32) -> Arc<Galley> {
    let format = TextFormat::simple(Weight::Medium.size(size), colour);
    let mut job = LayoutJob::single_section(as_painted(text).into_owned(), format);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

pub fn put(ui: &Ui, rect: Rect, align: Align2, galley: Arc<Galley>) {
    let place = align.align_size_within_rect(galley.size(), rect);
    ui.painter().galley(place.min, galley, Color32::PLACEHOLDER);
}

/// The dark button: Save, Open and send.
pub fn pill(ui: &Ui, response: &Response, rect: Rect, palette: Palette) {
    let faded = palette.ink.lerp_to_gamma(palette.back, 0.16);
    let fill = hover(ui, response, palette.ink, faded);
    let radius = rect.height() / 2.0;
    ui.painter().rect_filled(rect, corners(radius), fill);
    focus_ring(ui, response, rect, radius, palette.dim);
}

/// Part of a texture in a rectangle with round corners.
pub fn image(ui: &Ui, rect: Rect, radius: f32, texture: eframe::egui::TextureId, uv: Rect) {
    let shape = RectShape::filled(rect, corners(radius), Color32::WHITE);
    ui.painter().add(shape.with_texture(texture, uv));
}

pub const WHOLE: Rect = Rect {
    min: pos2(0.0, 0.0),
    max: pos2(1.0, 1.0),
};

#[cfg(test)]
mod tests {
    use super::as_painted;

    #[test]
    fn words_go_in_the_order_they_are_read() {
        assert_eq!(as_painted("my video 2.mp4"), "my video 2.mp4");
        assert_eq!(as_painted("مقطع فيديو.mp4"), "فيديو مقطع.mp4");
        assert_eq!(
            as_painted("Saved as مقطع فيديو.mp4"),
            "Saved as فيديو مقطع.mp4"
        );
        assert_eq!(as_painted("مقطع 🎬.mp4"), "مقطع 🎬.mp4");
        assert_eq!(as_painted(""), "");
    }
}
