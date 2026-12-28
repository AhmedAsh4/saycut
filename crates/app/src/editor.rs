//! The open video: the picture, the filmstrip, the chips and the box you type in.

use crate::app::Saycut;
use crate::film::Play;
use crate::theme::{ACCENT, Icon, Palette, Weight};
use crate::widgets::{
    WHOLE, corners, focus_ring, hover, image, line, pill, press, put, short_line,
};
use crate::window::{ASK, BAR, pixels};
use eframe::egui::{
    Align2, CornerRadius, Frame, Galley, Key, Rect, Role, Sense, Stroke, StrokeKind, TextEdit, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};
use saycut_core::{Chip, Micros, clock};
use std::sync::Arc;

const SECOND: Micros = 1_000_000;
/// Height below the picture with one row of chips, or none.
const BELOW: f32 = 236.0;
const STRIP: f32 = 56.0;
const HANDLE: f32 = 12.0;
/// Each picture in the filmstrip is about this wide, with a gap after it.
const PLACE: f32 = 75.0;
const GAP: f32 = 2.0;
const CHIP: f32 = 40.0;
const CHIP_GAP: f32 = 8.0;
const LONGEST_REQUEST: usize = 1000;

/// Where the picture goes, whatever its shape.
pub fn picture_space(space: Rect, chip_rows: usize) -> Rect {
    let extra = (chip_rows.max(1) - 1) as f32 * (CHIP + CHIP_GAP);
    Rect::from_min_max(
        pos2(space.left() + 24.0, space.top() + BAR + 4.0),
        pos2(space.right() - 24.0, space.bottom() - BELOW - extra),
    )
}

/// `0:08`: whole seconds, so it can be read while it changes.
fn seconds(time: Micros) -> String {
    clock(time - time % SECOND)
}

struct Laid {
    chip: Chip,
    label: Arc<Galley>,
    rect: Rect,
}

impl Saycut {
    pub fn editor(&mut self, ui: &mut Ui, space: Rect, palette: Palette) {
        let chips = self.lay_out_chips(ui, space, palette);
        let first = chips.first().map_or(0.0, |chip| chip.rect.top());
        let rows = chips.last().map_or(1, |chip| {
            1 + ((chip.rect.top() - first) / (CHIP + CHIP_GAP)).round() as usize
        });
        let room = picture_space(space, rows);
        self.set_room(pixels(room.size(), ui.pixels_per_point()));
        self.picture_on(ui, room, palette);
        let strip = Rect::from_min_size(
            pos2(space.left() + 88.0, room.bottom() + 20.0),
            vec2(space.width() - 220.0, STRIP),
        );
        self.play_button(ui, space, strip, palette);
        self.filmstrip(ui, strip, palette);
        self.time(ui, space, strip, palette);
        self.chips(ui, chips, palette);
        self.words(ui, space, palette);
    }

    fn picture_on(&self, ui: &Ui, room: Rect, palette: Palette) {
        let Some(film) = &self.film else { return };
        let (width, height) = film.picture.shape;
        let shape = vec2(width as f32, height as f32);
        let scale = (room.width() / shape.x).min(room.height() / shape.y);
        let density = ui.pixels_per_point();
        let mut size = shape * scale;
        // The canvas is a whole number of pixels. Showing it at exactly its size keeps it sharp.
        let drawn = film.picture.canvas.size;
        let drawn = vec2(drawn.0 as f32, drawn.1 as f32) / density;
        if (drawn - size).abs().max_elem() < 4.0 / density {
            size = drawn;
        }
        let corner = ((room.center() - size / 2.0).to_vec2() * density).round() / density;
        let rect = Rect::from_min_size(corner.to_pos2(), size);
        image(ui, rect, 14.0, film.picture.canvas.id, WHOLE);
        let named = ui.interact(rect, ui.scope_id().with("picture"), Sense::hover());
        named.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Preview"));
        let _ = palette;
    }

    fn play_button(&mut self, ui: &Ui, space: Rect, strip: Rect, palette: Palette) {
        let playing = self.is_playing();
        let (icon, name) = if playing {
            (Icon::Pause, "Pause")
        } else {
            (Icon::Play, "Play")
        };
        let centre = pos2(space.left() + 49.0, strip.center().y);
        let rect = Rect::from_center_size(centre, Vec2::splat(40.0));
        let button = press(ui, rect, "play", name, true);
        let back = hover(ui, &button, palette.back, palette.soft);
        ui.painter().circle_filled(centre, 20.0, back);
        focus_ring(ui, &button, rect, 20.0, palette.dim);
        self.icons
            .paint(ui.painter(), icon, centre, 24.0, palette.ink);
        if button.clicked() {
            self.play_or_pause();
        }
    }

    fn filmstrip(&mut self, ui: &Ui, strip: Rect, palette: Palette) {
        let inner = strip.shrink2(vec2(HANDLE, 0.0));
        self.thumbnail_places(ui, strip, inner, palette);
        self.scrub(ui, strip, inner);
        let left = Rect::from_min_max(strip.min, pos2(inner.left(), strip.bottom()));
        let right = Rect::from_min_max(pos2(inner.right(), strip.top()), strip.max);
        let round = |west, east| CornerRadius {
            nw: west,
            sw: west,
            ne: east,
            se: east,
        };
        for (handle, shape) in [(left, round(10, 0)), (right, round(0, 10))] {
            ui.painter().rect_filled(handle, shape, palette.ink);
            let grip = Rect::from_center_size(handle.center(), vec2(2.0, 16.0));
            ui.painter().rect_filled(grip, corners(1.0), palette.back);
        }
        let Some(film) = &self.film else { return };
        let part = film.at as f32 / film.timeline.duration().max(1) as f32;
        let x = inner.left() + inner.width() * part.clamp(0.0, 1.0);
        let gap = Rect::from_center_size(pos2(x, strip.center().y), vec2(8.0, STRIP));
        ui.painter().rect_filled(gap, 0.0, palette.back);
        let playhead = Rect::from_center_size(gap.center(), vec2(4.0, STRIP + 14.0));
        ui.painter().rect_filled(playhead, corners(2.0), ACCENT);
    }

    fn thumbnail_places(&mut self, ui: &Ui, strip: Rect, inner: Rect, palette: Palette) {
        let Some(film) = &self.film else { return };
        let count = (strip.width() / PLACE).round().max(1.0);
        let step = (strip.width() + GAP) / count;
        let size = vec2(step - GAP, STRIP);
        let mut times = Vec::new();
        for i in 0..count as usize {
            let corner = pos2(strip.left() + step * i as f32, strip.top());
            let place = Rect::from_min_size(corner, size);
            let shown = place.intersect(inner);
            let part = (shown.center().x - inner.left()) / inner.width();
            let view = (f64::from(part) * film.timeline.duration() as f64) as Micros;
            let time = film.keyframe(film.timeline.source_at(view));
            times.push(time);
            match film.thumbnails.get(&time) {
                Some(canvas) => {
                    let across = |x: f32| (x - place.left()) / place.width();
                    let uv = Rect::from_min_max(
                        pos2(across(shown.left()), 0.0),
                        pos2(across(shown.right()), 1.0),
                    );
                    image(ui, shown, 0.0, canvas.id, uv);
                }
                None => {
                    ui.painter().rect_filled(shown, 0.0, palette.soft);
                }
            }
        }
        // Twice the size on ordinary screens too, because the places change width with the window.
        self.want_thumbnails(times, pixels(size, ui.pixels_per_point().max(2.0)));
    }

    /// Clicking or dragging along the strip moves the playhead.
    fn scrub(&mut self, ui: &Ui, strip: Rect, inner: Rect) {
        let id = ui.scope_id().with("strip");
        let response = ui.interact(strip, id, Sense::click_and_drag());
        let Some(film) = &self.film else { return };
        let (at, duration) = (film.at, film.timeline.duration());
        response.widget_info(|| {
            let mut info = WidgetInfo::slider(true, at as f64 / SECOND as f64, "Playhead");
            info.current_text_value = Some(format!("{} of {}", seconds(at), seconds(duration)));
            info
        });
        let pressed = response.is_pointer_button_down_on();
        if pressed && film.play != Play::Paused {
            self.pause();
            self.resume = true;
        }
        if let Some(mouse) = response.interact_pointer_pos()
            && (pressed || response.clicked())
        {
            let part = (mouse.x - inner.left()) / inner.width();
            self.seek((f64::from(part.clamp(0.0, 1.0)) * duration as f64) as Micros);
        }
        if !pressed && std::mem::take(&mut self.resume) {
            self.play();
        }
    }

    fn time(&self, ui: &Ui, space: Rect, strip: Rect, palette: Palette) {
        let Some(film) = &self.film else { return };
        let duration = film.timeline.duration();
        // Rounded, so a video of 13.98 seconds reads as 14, and the end reads as the end.
        let whole = (duration + SECOND / 2) / SECOND * SECOND;
        let at = if film.at >= duration { whole } else { film.at };
        let text = format!("{} / {}", seconds(at), seconds(whole));
        let place = Rect::from_min_max(
            pos2(strip.right(), strip.top()),
            pos2(space.right() - 24.0, strip.bottom()),
        );
        let text = line(ui, &text, Weight::Medium, 14.0, palette.dim);
        put(ui, place, Align2::RIGHT_CENTER, text);
    }

    /// Centred rows, the last one just above the box.
    fn lay_out_chips(&self, ui: &Ui, space: Rect, palette: Palette) -> Vec<Laid> {
        let Some(film) = &self.film else {
            return Vec::new();
        };
        let most = space.width() - 48.0;
        let mut rows: Vec<Vec<(Chip, Arc<Galley>, f32)>> = Vec::new();
        let mut used = f32::INFINITY;
        for chip in film.edits.chips() {
            let label = line(ui, &chip.label, Weight::Medium, 14.0, palette.ink);
            let width = label.size().x + if chip.swappable { 76.0 } else { 54.0 };
            if used + width > most {
                rows.push(Vec::new());
                used = 0.0;
            }
            used += width + CHIP_GAP;
            if let Some(row) = rows.last_mut() {
                row.push((chip, label, width));
            }
        }
        let count = rows.len();
        let last = space.bottom() - 142.0;
        let mut laid = Vec::new();
        for (i, row) in rows.into_iter().enumerate() {
            let top = last - (count - 1 - i) as f32 * (CHIP + CHIP_GAP);
            let width: f32 = row.iter().map(|chip| chip.2 + CHIP_GAP).sum();
            let mut x = (space.center().x - (width - CHIP_GAP) / 2.0).round();
            for (chip, label, width) in row {
                let rect = Rect::from_min_size(pos2(x, top), vec2(width, CHIP));
                x += width + CHIP_GAP;
                laid.push(Laid { chip, label, rect });
            }
        }
        laid
    }

    fn chips(&mut self, ui: &Ui, chips: Vec<Laid>, palette: Palette) {
        for Laid { chip, label, rect } in chips {
            let round = CHIP / 2.0;
            ui.painter().rect_filled(rect, corners(round), palette.soft);
            let mut text = rect.left() + 18.0;
            if chip.swappable {
                let place = Rect::from_min_size(rect.min, vec2(36.0, CHIP));
                let name = format!("Swap keep and cut: {}", chip.label);
                let button = press(ui, place, &format!("swap {:?}", chip.id), &name, true);
                let tint = hover(ui, &button, palette.ink, palette.dim);
                let centre = pos2(rect.left() + 20.5, rect.center().y);
                self.icons
                    .paint(ui.painter(), Icon::Swap, centre, 18.0, tint);
                focus_ring(ui, &button, place.shrink(4.0), 12.0, palette.dim);
                if button.clicked() {
                    self.edit(|edits| edits.swap(chip.id));
                }
                text += 22.0;
            }
            let place = Rect::from_min_max(pos2(text, rect.top()), rect.max);
            put(ui, place, Align2::LEFT_CENTER, label);
            let place = Rect::from_min_max(pos2(rect.right() - 34.0, rect.top()), rect.max);
            let name = format!("Remove {}", chip.label);
            let button = press(ui, place, &format!("remove {:?}", chip.id), &name, true);
            let tint = hover(ui, &button, palette.dim, palette.ink);
            let centre = pos2(rect.right() - 18.0, rect.center().y);
            self.icons
                .paint(ui.painter(), Icon::Remove, centre, 16.0, tint);
            focus_ring(ui, &button, place.shrink(4.0), 12.0, palette.dim);
            if button.clicked() {
                self.edit(|edits| edits.remove(chip.id));
            }
        }
    }

    /// The box, its button, and one line for whatever there is to say.
    fn words(&mut self, ui: &mut Ui, space: Rect, palette: Palette) {
        let size = vec2((space.width() - 48.0).min(680.0), 56.0);
        let place = Rect::from_center_size(pos2(space.center().x, space.bottom() - 56.0), size);
        let stroke = Stroke::new(1.0, palette.line);
        ui.painter()
            .rect_stroke(place, corners(28.0), stroke, StrokeKind::Inside);
        let id = ui.scope_id().with(ASK);
        let inside = Rect::from_min_max(
            pos2(place.left() + 27.0, place.top()),
            pos2(place.right() - 60.0, place.bottom()),
        );
        let hint = line(
            ui,
            "Make it vertical and mute it",
            Weight::Regular,
            17.0,
            palette.dim,
        );
        let empty = self.text.is_empty();
        let edit = TextEdit::singleline(&mut self.text)
            .id(id)
            .font(Weight::Regular.size(17.0))
            .text_color(palette.ink)
            .frame(Frame::NONE)
            .char_limit(LONGEST_REQUEST)
            .align(Align2::LEFT_CENTER)
            .min_size(inside.size())
            .desired_width(inside.width());
        let response = ui.put(inside, edit);
        let _ = response.clone().accessible_name("What to change");
        if empty && self.text.is_empty() {
            put(ui, inside, Align2::LEFT_CENTER, hint);
        }
        if response.changed() {
            let text = std::mem::take(&mut self.text);
            self.need_fonts(&text);
            self.text = text;
        }
        let entered = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));

        let centre = pos2(place.right() - 29.0, place.center().y);
        let round = Rect::from_center_size(centre, Vec2::splat(42.0));
        let button = press(ui, round, "send", "Apply", true);
        pill(ui, &button, round, palette);
        self.icons
            .paint(ui.painter(), Icon::Send, centre, 24.0, palette.back);
        if entered || button.clicked() {
            self.ask();
        }
        // Typing works without clicking first.
        if entered || button.clicked() || ui.memory(|memory| memory.focused().is_none()) {
            response.request_focus();
        }
        if let Some(message) = &self.message {
            let text = short_line(ui, message, 13.0, palette.dim, space.width() - 48.0);
            let below = Rect::from_min_max(pos2(space.left(), place.bottom()), space.max);
            put(ui, below, Align2::CENTER_CENTER, text);
        }
    }
}
