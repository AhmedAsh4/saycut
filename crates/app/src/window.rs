//! The window: its bar, its edges, the first screen, and the keys that work everywhere.

use crate::app::Saycut;
use crate::editor::{PICTURE, STRIP_ID};
use crate::film::Play;
use crate::theme::{Icon, LIGHT, Palette, Weight, palette};
use crate::widgets::{corners, focus_ring, hover, line, pill, press, put, say, short_line};
use eframe::egui::epaint::text::{LayoutJob, TextFormat};
use eframe::egui::{
    Align2, CursorIcon, Event, Key, Modifiers, Rect, ResizeDirection, Sense, Ui, Vec2,
    ViewportCommand, pos2, vec2,
};

pub const SIZE: [f32; 2] = [1120.0, 760.0];
pub const SMALLEST: [f32; 2] = [720.0, 520.0];
pub const BAR: f32 = 56.0;
/// How close to the edge the mouse resizes the window.
const EDGE: f32 = 5.0;
const MARGIN: f32 = 24.0;
pub const ASK: &str = "ask";

/// Room for the picture before the window has been laid out once.
pub fn first_room(scale: f32) -> (u32, u32) {
    let space = Rect::from_min_size(pos2(0.0, 0.0), SIZE.into());
    let room = crate::editor::picture_space(space, 1);
    pixels(room.size(), scale)
}

pub fn pixels(size: Vec2, scale: f32) -> (u32, u32) {
    let side = |side: f32| (side * scale).max(2.0) as u32;
    (side(size.x), side(size.y))
}

impl Saycut {
    pub fn window(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let palette = palette(ui.ctx());
        let space = ui.max_rect();
        ui.painter().rect_filled(space, 0.0, palette.back);
        self.keys(ui, frame);
        self.dropped(ui);
        let bar = Rect::from_min_size(space.min, vec2(space.width(), BAR));
        drag_window(ui, bar);
        if self.film.is_some() {
            self.editor(ui, space, palette);
            self.file(ui, bar, palette);
        } else {
            self.welcome(ui, space, palette, frame);
        }
        if ui.input(|input| !input.raw.hovered_files.is_empty()) && self.film.is_some() {
            self.invitation(ui, drop_area(space), palette);
        }
        self.window_buttons(ui, bar, palette);
        resize_edges(ui, space);
    }

    fn keys(&mut self, ui: &Ui, frame: &eframe::Frame) {
        let context = ui.ctx();
        let pressed = |modifiers, key| context.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Modifiers::COMMAND, Key::O) {
            self.choose(frame);
        }
        if self.film.is_none() {
            return;
        }
        if pressed(Modifiers::COMMAND, Key::S) {
            self.save();
        }
        if self.moving.is_some() && pressed(Modifiers::NONE, Key::Escape) {
            self.put_back();
        }
        let ask = ui.scope_id().with(ASK);
        let on = context.memory(|memory| memory.focused());
        let in_box = on.is_none_or(|id| id == ask);
        // Keys belong to words that are being typed.
        if self.rewording.is_some() || (in_box && !self.text.is_empty()) {
            return;
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || pressed(Modifiers::COMMAND, Key::Y)
        {
            self.redo();
        } else if pressed(Modifiers::COMMAND, Key::Z) {
            self.undo();
        }
        let named = |name| on == Some(ui.scope_id().with(name));
        let on_handle = named("start") || named("end");
        let on_video = named(PICTURE) || named(STRIP_ID);
        // Anywhere else, Space presses the button and the arrows go to the next one.
        if in_box || on_video || on_handle {
            let untyped = || {
                let typed = |event: &Event| matches!(event, Event::Text(_));
                context.input_mut(|input| input.events.retain(|event| !typed(event)));
            };
            if pressed(Modifiers::NONE, Key::Space) {
                untyped();
                self.play_or_pause();
            }
            // Letters are for typing until the video is what was chosen.
            if on_video {
                if pressed(Modifiers::NONE, Key::J) {
                    untyped();
                    self.play(true);
                }
                if pressed(Modifiers::NONE, Key::K) {
                    untyped();
                    self.pause();
                }
                if pressed(Modifiers::NONE, Key::L) {
                    untyped();
                    self.play(false);
                }
            }
            let alt = context.input(|input| input.modifiers.alt);
            if !on_handle && !alt {
                let count =
                    |key| context.input_mut(|i| i.count_and_consume_key(Modifiers::NONE, key));
                let steps = count(Key::ArrowRight) as i64 - count(Key::ArrowLeft) as i64;
                if steps != 0 {
                    self.step(steps);
                }
            }
        }
        // Typing works from anywhere.
        let typed = |event: &Event| match event {
            Event::Text(text) | Event::Paste(text) => !text.trim().is_empty(),
            _ => false,
        };
        if !in_box && context.input(|input| input.events.iter().any(typed)) {
            context.memory_mut(|memory| memory.request_focus(ask));
        }
    }

    fn undo(&mut self) {
        if self.film.as_ref().is_some_and(|film| film.edits.can_undo()) {
            self.edit(|edits| {
                edits.undo();
                Ok(())
            });
        }
    }

    fn redo(&mut self) {
        if self.film.as_ref().is_some_and(|film| film.edits.can_redo()) {
            self.edit(|edits| {
                edits.redo();
                Ok(())
            });
        }
    }

    fn dropped(&mut self, ui: &Ui) {
        let file = ui.input(|input| {
            let mut files = input.raw.dropped_files.iter();
            files.next().map(|file| file.path().to_path_buf())
        });
        if let Some(file) = file {
            self.open(file);
        }
    }

    /// Mark, name, Undo and Save.
    fn file(&mut self, ui: &Ui, bar: Rect, palette: Palette) {
        let (right, middle) = (bar.right(), bar.center().y);
        self.mark(ui, pos2(bar.left() + 37.0, middle), 26.0, palette);

        let undo = Rect::from_center_size(pos2(right - 247.5, middle), Vec2::splat(36.0));
        let can = self.film.as_ref().is_some_and(|film| film.edits.can_undo());
        let button = press(ui, undo, "undo", "Undo", can);
        let resting = if can { palette.ink } else { palette.line };
        let back = hover(ui, &button, palette.back, palette.soft);
        ui.painter().circle_filled(undo.center(), 18.0, back);
        focus_ring(ui, &button, undo, 18.0, palette.dim);
        self.icons
            .paint(ui.painter(), Icon::Undo, undo.center(), 20.0, resting);
        if button.clicked() {
            self.undo();
        }

        let save = Rect::from_min_max(
            pos2(right - 217.0, middle - 18.0),
            pos2(right - 144.0, middle + 18.0),
        );
        let percent = self.saving.as_ref().map(|saving| saving.percent());
        let name = if percent.is_some() {
            "Stop saving"
        } else {
            "Save"
        };
        let button = press(ui, save, "save", name, true);
        let label = match percent {
            Some(_) if button.hovered() => "Stop".into(),
            Some(percent) => format!("{percent}%"),
            None => "Save".into(),
        };
        pill(ui, &button, save, palette);
        let label = line(ui, &label, Weight::SemiBold, 14.0, palette.back);
        put(ui, save, Align2::CENTER_CENTER, label);
        if button.clicked() {
            match percent {
                Some(_) => self.stop_saving(),
                None => self.save(),
            }
        }
        self.name(ui, bar, palette);
    }

    fn name(&mut self, ui: &Ui, bar: Rect, palette: Palette) {
        let Some(film) = &self.film else { return };
        let space = bar.shrink2(vec2(280.0, 8.0));
        let Some(saved) = &film.saved else {
            let name = short_line(ui, &film.name, 14.0, palette.dim, space.width());
            say(ui, space, "name", &film.name, false);
            return put(ui, space, Align2::CENTER_CENTER, name);
        };
        let text = format!("Saved as {}", crate::film::shown_name(saved));
        let name = short_line(ui, &text, 14.0, palette.ink, space.width());
        let place = Align2::CENTER_CENTER.align_size_within_rect(name.size(), space);
        let place = place.expand2(vec2(12.0, 6.0));
        let button = press(
            ui,
            place,
            "saved",
            &format!("{text}. Open its folder"),
            true,
        );
        let back = hover(ui, &button, palette.back, palette.soft);
        ui.painter()
            .rect_filled(place, corners(place.height() / 2.0), back);
        focus_ring(ui, &button, place, place.height() / 2.0, palette.dim);
        put(ui, place, Align2::CENTER_CENTER, name);
        if button.clicked() {
            self.show_saved();
        }
    }

    fn mark(&mut self, ui: &Ui, centre: eframe::egui::Pos2, size: f32, palette: Palette) {
        let icon = if palette.back == LIGHT.back {
            Icon::MarkLight
        } else {
            Icon::MarkDark
        };
        let own = eframe::egui::Color32::WHITE;
        self.icons.paint(ui.painter(), icon, centre, size, own);
    }

    fn window_buttons(&mut self, ui: &Ui, bar: Rect, palette: Palette) {
        let maximised = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        let (middle, second) = if maximised {
            (Icon::Restore, "Restore")
        } else {
            (Icon::Maximise, "Maximise")
        };
        for (icon, name, from_right, command) in [
            (
                Icon::Minimise,
                "Minimise",
                110.0,
                ViewportCommand::Minimized(true),
            ),
            (middle, second, 66.0, ViewportCommand::Maximized(!maximised)),
            (Icon::Close, "Close", 22.0, ViewportCommand::Close),
        ] {
            let centre = pos2(bar.right() - from_right, bar.center().y);
            let rect = Rect::from_center_size(centre, Vec2::splat(36.0));
            let button = press(ui, rect, name, name, true);
            let back = hover(ui, &button, palette.soft.gamma_multiply(0.0), palette.soft);
            ui.painter().circle_filled(centre, 18.0, back);
            focus_ring(ui, &button, rect, 18.0, palette.dim);
            self.icons
                .paint(ui.painter(), icon, centre, 16.0, palette.dim);
            if button.clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
    }

    /// The first screen. All of it takes a video.
    fn welcome(&mut self, ui: &Ui, space: Rect, palette: Palette, frame: &eframe::Frame) {
        let area = drop_area(space);
        self.invitation(ui, area, palette);
        let open = Rect::from_center_size(area.center() + vec2(0.0, 104.0), vec2(98.0, 48.0));
        let button = press(ui, open, "open", "Open a video", true);
        pill(ui, &button, open, palette);
        let label = line(ui, "Open", Weight::SemiBold, 16.0, palette.back);
        put(ui, open, Align2::CENTER_CENTER, label);
        if button.clicked() {
            self.choose(frame);
        }
        if let Some(message) = &self.message {
            let text = short_line(ui, message, 15.0, palette.dim, area.width() - 32.0);
            let below =
                Rect::from_center_size(open.center() + vec2(0.0, 56.0), vec2(area.width(), 24.0));
            put(ui, below, Align2::CENTER_CENTER, text);
            say(ui, below, "message", message, true);
        }
    }

    fn invitation(&mut self, ui: &Ui, area: Rect, palette: Palette) {
        ui.painter().rect_filled(area, corners(14.0), palette.soft);
        let centre = area.center();
        self.mark(ui, centre - vec2(0.0, 72.0), 112.0, palette);
        let mut format = TextFormat::simple(Weight::SemiBold.size(34.0), palette.ink);
        format.extra_letter_spacing = -0.6;
        let text = LayoutJob::single_section("Drop a video".into(), format);
        let text = ui.painter().layout_job(text);
        let place = Rect::from_center_size(centre + vec2(0.0, 32.0), vec2(area.width(), 48.0));
        put(ui, place, Align2::CENTER_CENTER, text);
    }

    /// Whether anything on screen moves by itself.
    pub fn is_playing(&self) -> bool {
        self.film
            .as_ref()
            .is_some_and(|film| film.play != Play::Paused)
    }
}

fn drop_area(space: Rect) -> Rect {
    Rect::from_min_max(
        pos2(space.left() + MARGIN, space.top() + BAR),
        space.max - Vec2::splat(MARGIN),
    )
}

fn drag_window(ui: &Ui, bar: Rect) {
    // Not `click_and_drag`, which would also stop the Tab key here.
    let grip = ui.interact(bar, ui.scope_id().with("bar"), Sense::CLICK | Sense::DRAG);
    if grip.double_clicked() {
        let maximised = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximised));
    } else if grip.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// The system draws no frame around this window, so its edges are ours to handle.
fn resize_edges(ui: &Ui, space: Rect) {
    let (maximised, mouse, down) = ui.input(|input| {
        let full = input.viewport().maximized.unwrap_or(false);
        (
            full,
            input.pointer.hover_pos(),
            input.pointer.primary_pressed(),
        )
    });
    let Some(mouse) = mouse.filter(|_| !maximised) else {
        return;
    };
    let near = |a: f32, b: f32| (a - b).abs() < EDGE;
    let (left, right) = (near(mouse.x, space.left()), near(mouse.x, space.right()));
    let (top, bottom) = (near(mouse.y, space.top()), near(mouse.y, space.bottom()));
    let (direction, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::West, CursorIcon::ResizeWest),
        (_, true, ..) => (ResizeDirection::East, CursorIcon::ResizeEast),
        (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (_, _, _, true) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        _ => return,
    };
    ui.ctx().set_cursor_icon(cursor);
    if down {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}
