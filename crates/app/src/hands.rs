//! Edits made by hand: the ends of the filmstrip, the crop, and typing over a chip. They end up as the same edits
//! that asking for them makes, once they are let go.

use crate::app::Saycut;
use crate::film::Film;
use crate::preview::Scene;
use crate::theme::{Palette, Weight};
use crate::widgets::{corners, focus_ring};
use eframe::egui::text::CCursorRange;
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
    Align2, CornerRadius, CursorIcon, EventFilter, Frame, Id, Key, Modifiers, Rect, Response, Role,
    Sense, TextEdit, Ui, Vec2, WidgetInfo, accesskit::Action as Asked, pos2, vec2,
};
use saycut_core::{
    Action, Edge, EditId, EditKind, Fit, Micros, PastEnd, Ratio, Span, Timeline, clock,
};

const SECOND: Micros = 1_000_000;
/// One press of an arrow key on a handle.
const NUDGE: Micros = SECOND / 10;
/// One press of an arrow key on the crop, as part of the way it can go.
const CROP_NUDGE: f64 = 0.02;
pub const HANDLE: f32 = 12.0;
/// How far outside a handle the mouse still finds it.
const REACH: f32 = 8.0;
const LONGEST_LABEL: usize = 60;
const ARROWS: [Key; 4] = [
    Key::ArrowLeft,
    Key::ArrowRight,
    Key::ArrowUp,
    Key::ArrowDown,
];

/// Something held by the mouse or an arrow key. The video itself only changes when it is let go.
pub struct Moving {
    pub what: Held,
    by_keys: bool,
}

#[derive(Clone, Copy)]
pub enum Held {
    /// An end of the video, and the moment of the original it would move to.
    Edge {
        edge: Edge,
        to: Micros,
        /// Where the mouse took hold of it, and the end's place at that time.
        from: (f32, f32),
    },
    Crop {
        id: EditId,
        ratio: Ratio,
        x: f64,
        y: f64,
    },
}

/// A chip whose label is being typed over.
pub struct Rewording {
    pub id: EditId,
    pub text: String,
    /// Not on screen yet.
    fresh: bool,
}

/// Which end of the filmstrip. Backwards, the left one is the end of the original.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn edge(self, timeline: &Timeline) -> Edge {
        match (self, timeline.reversed) {
            (Self::Left, false) | (Self::Right, true) => Edge::Start,
            _ => Edge::End,
        }
    }
}

impl Film {
    /// The video with nothing cut out, which is what the filmstrip shows while an end is held.
    pub fn whole(&self) -> Timeline {
        let duration = self.info.duration;
        Timeline {
            segments: vec![Span {
                from: 0,
                to: duration,
            }],
            ..self.timeline
        }
    }

    /// What to show while something is held.
    pub fn held(&self, held: Held) -> Scene {
        let mut scene = self.scene();
        match held {
            Held::Edge { edge, to, .. } => {
                let timeline = self.whole();
                let at = moment(&timeline, to);
                let last = Side::Right.edge(&timeline) == edge;
                scene.at = (at - Micros::from(last)).clamp(0, (timeline.duration() - 1).max(0));
                scene.timeline = timeline;
            }
            Held::Crop { id, .. } => {
                let mut edits = self.edits.clone();
                if let Some(action) = held.crop()
                    && edits.set(id, action, PastEnd::Clamp).is_ok()
                    && let Ok(output) = edits.output(1.0)
                {
                    scene.output = output;
                }
            }
        }
        // There is nothing to aim at in a frame that a fade has made black.
        (scene.output.fade_in, scene.output.fade_out) = (0, 0);
        scene
    }

    /// The video as it would be if this end were let go now.
    pub fn trimmed(&self, moving: Option<&Moving>) -> Option<Timeline> {
        let Held::Edge { edge, to, .. } = moving?.what else {
            return None;
        };
        let mut edits = self.edits.clone();
        // One that can't be made stays as it is.
        let _ = edits.move_edge(edge, to);
        Some(edits.timeline())
    }

    fn end(&self, edge: Edge) -> Micros {
        let segments = &self.timeline.segments;
        match edge {
            Edge::Start => segments.first().map_or(0, |s| s.from),
            Edge::End => segments.last().map_or(0, |s| s.to),
        }
    }

    /// The crop that a drag would move, if the picture is cropped at all.
    fn crop(&self) -> Option<Held> {
        self.edits.list().iter().find_map(|edit| match edit.kind {
            EditKind::Reframe {
                ratio,
                fit: Fit::Crop,
                x,
                y,
            } => Some(Held::Crop {
                id: edit.id,
                ratio,
                x,
                y,
            }),
            _ => None,
        })
    }
}

impl Held {
    fn crop(self) -> Option<Action> {
        match self {
            Self::Edge { .. } => None,
            Self::Crop { ratio, x, y, .. } => Some(Action::Reframe {
                ratio,
                fit: Fit::Crop,
                x,
                y,
            }),
        }
    }
}

/// Where a moment of the original is in a timeline that has all of it.
fn moment(whole: &Timeline, source: Micros) -> Micros {
    let at = Span {
        from: source,
        to: source,
    };
    whole.view_span(at).0
}

/// Where both ends are in the filmstrip, from 0 to 1. At its own ends, unless one is held.
fn ends(film: &Film, moving: Option<&Moving>) -> (f32, f32) {
    let Some(Held::Edge { edge, to, .. }) = moving.map(|moving| moving.what) else {
        return (0.0, 1.0);
    };
    let whole = film.whole();
    let part = |source| moment(&whole, source) as f32 / whole.duration().max(1) as f32;
    let other = part(film.end(match edge {
        Edge::Start => Edge::End,
        Edge::End => Edge::Start,
    }));
    let this = part(to);
    if Side::Left.edge(&whole) == edge {
        (this.min(other), other)
    } else {
        (other, this.max(other))
    }
}

/// The parts of the whole video that `kept` leaves out, from 0 to 1.
pub fn gone(film: &Film, kept: &Timeline) -> Vec<(f32, f32)> {
    let whole = film.whole();
    let part = |source| moment(&whole, source) as f32 / whole.duration().max(1) as f32;
    let starts = kept.segments.iter().map(|s| s.from);
    let ends = kept.segments.iter().map(|s| s.to);
    let from = std::iter::once(0).chain(ends);
    let to = starts.chain(std::iter::once(film.info.duration));
    from.zip(to)
        .filter(|(from, to)| from < to)
        .map(|(from, to)| (part(from), part(to)))
        .map(|(a, b)| (a.min(b), a.max(b)))
        .collect()
}

/// Keeps the arrow keys for a widget instead of moving to the next one.
pub fn take_arrows(ui: &Ui, id: Id) {
    let filter = EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..Default::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
}

/// Tells screen readers that a slider can go up and down, and counts how often they asked for it.
pub fn asked_steps(ui: &Ui, response: &Response, most: Micros) -> Micros {
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(most as f64 / SECOND as f64);
        node.add_action(Asked::Increment);
        node.add_action(Asked::Decrement);
    });
    let count = |action| {
        ui.input(|input| input.num_accesskit_action_requests(response.id, action)) as Micros
    };
    count(Asked::Increment) - count(Asked::Decrement)
}

impl Saycut {
    fn hold(&mut self, what: Held, by_keys: bool) {
        if self.is_playing() {
            self.pause();
            self.resume = true;
        }
        self.moving = Some(Moving { what, by_keys });
        self.refresh();
    }

    /// Makes the edit.
    fn let_go(&mut self) {
        let Some(moving) = self.moving.take() else {
            return;
        };
        match moving.what {
            Held::Edge { edge, to, .. } => self.edit(|edits| edits.move_edge(edge, to)),
            Held::Crop { id, .. } => {
                if let Some(action) = moving.what.crop() {
                    self.edit(|edits| edits.set(id, action, PastEnd::Clamp));
                }
            }
        }
        self.carry_on();
    }

    /// Forgets what was held.
    pub fn put_back(&mut self) {
        if self.moving.take().is_some() {
            self.carry_on();
        }
    }

    fn carry_on(&mut self) {
        self.refresh();
        self.resume_playing();
    }

    /// Lets go of what the arrow keys hold once they are up, so holding one down is a single edit.
    pub fn check_keys_up(&mut self, ui: &Ui) {
        let by_keys = self.moving.as_ref().is_some_and(|moving| moving.by_keys);
        if by_keys && !ui.input(|input| ARROWS.iter().any(|key| input.key_down(*key))) {
            self.let_go();
        }
    }

    /// Both ends of the filmstrip: drawn, dragged, and moved with the arrow keys.
    pub fn handles(&mut self, ui: &Ui, space: Rect, strip: Rect, palette: Palette) {
        for side in [Side::Left, Side::Right] {
            self.handle(ui, space, strip, side, palette);
        }
    }

    fn handle(&mut self, ui: &Ui, space: Rect, strip: Rect, side: Side, palette: Palette) {
        let Some(film) = &self.film else { return };
        let inner = strip.shrink2(vec2(HANDLE, 0.0));
        let parts = ends(film, self.moving.as_ref());
        let (name, id, part, shape) = match side {
            Side::Left => ("Start", "start", parts.0, [10, 0]),
            Side::Right => ("End", "end", parts.1, [0, 10]),
        };
        let x = inner.left() + inner.width() * part;
        let (rect, reach) = match side {
            Side::Left => (
                Rect::from_min_max(pos2(x - HANDLE, strip.top()), pos2(x, strip.bottom())),
                [REACH, 0.0],
            ),
            Side::Right => (
                Rect::from_min_max(pos2(x, strip.top()), pos2(x + HANDLE, strip.bottom())),
                [0.0, REACH],
            ),
        };
        let place = Rect::from_min_max(
            pos2(rect.left() - reach[0], rect.top()),
            pos2(rect.right() + reach[1], rect.bottom()),
        );
        let response = ui
            .interact(place, ui.scope_id().with(id), Sense::click_and_drag())
            .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
        let whole = film.whole();
        let edge = side.edge(&whole);
        let to = match self.moving.as_ref().map(|moving| moving.what) {
            Some(Held::Edge { edge: held, to, .. }) if held == edge => to,
            _ => film.end(edge),
        };
        let at = moment(&whole, to);
        response.widget_info(|| {
            let mut info = WidgetInfo::slider(true, at as f64 / SECOND as f64, name);
            info.current_text_value = Some(format!("{} of {}", clock(at), clock(whole.duration())));
            info
        });
        let round = CornerRadius {
            nw: shape[0],
            sw: shape[0],
            ne: shape[1],
            se: shape[1],
        };
        ui.painter().rect_filled(rect, round, palette.ink);
        let grip = Rect::from_center_size(rect.center(), vec2(2.0, 16.0));
        ui.painter().rect_filled(grip, corners(1.0), palette.back);
        focus_ring(ui, &response, rect, 4.0, palette.dim);

        take_arrows(ui, response.id);
        let mut steps = asked_steps(ui, &response, whole.duration());
        if response.has_focus() {
            let presses = |key| ui.input(|input| input.num_presses(key)) as Micros;
            steps += presses(Key::ArrowRight) - presses(Key::ArrowLeft);
        }
        let mouse = ui.input(|input| input.pointer.interact_pos());
        let pressed = ui.input(|input| input.pointer.primary_pressed());
        if steps != 0 {
            let to = self.kept_apart(edge, at + steps * NUDGE);
            let from = (0.0, 0.0);
            self.hold(Held::Edge { edge, to, from }, true);
        } else if pressed && response.is_pointer_button_down_on() {
            let part = at as f32 / whole.duration().max(1) as f32;
            let from = (mouse.map_or(x, |mouse| mouse.x), part);
            self.hold(Held::Edge { edge, to, from }, false);
        }
        let Some(Moving {
            what: Held::Edge {
                edge: held, from, ..
            },
            by_keys: false,
        }) = self.moving
        else {
            return;
        };
        if held != edge {
            return;
        }
        if !response.is_pointer_button_down_on() {
            return self.let_go();
        }
        let Some(mouse) = mouse else { return };
        // The strip now shows all of the video, so the end may be far from the mouse. Going outwards, it moves
        // faster when there wouldn't be enough window left to get all the way.
        let (went, start) = (mouse.x - from.0, from.1 * inner.width());
        let faster = |way: f32, room: f32| (way / room.max(1.0)).max(1.0);
        let went = if went < 0.0 {
            went * faster(start, from.0 - space.left() - REACH)
        } else {
            went * faster(inner.width() - start, space.right() - REACH - from.0)
        };
        let part = f64::from((start + went) / inner.width()).clamp(0.0, 1.0);
        let new = if went == 0.0 {
            // Exactly where it was, and not a rounded moment beside it.
            self.film.as_ref().map_or(to, |film| film.end(edge))
        } else {
            self.kept_apart(edge, (part * whole.duration() as f64).round() as Micros)
        };
        if new != to
            && let Some(moving) = &mut self.moving
        {
            moving.what = Held::Edge {
                edge,
                to: new,
                from,
            };
            self.refresh();
        }
    }

    /// A moment of the whole video as one of the original, no further than just before the other end.
    fn kept_apart(&self, edge: Edge, view: Micros) -> Micros {
        let Some(film) = &self.film else { return 0 };
        let whole = film.whole();
        let view = view.clamp(0, whole.duration());
        let to = whole.source_span(view, view).from;
        match edge {
            Edge::Start => to.min(film.end(Edge::End) - NUDGE).max(0),
            Edge::End => to
                .max(film.end(Edge::Start) + NUDGE)
                .min(film.info.duration),
        }
    }

    /// Dragging the picture moves what is seen of it when it is cropped. With Alt, the arrow keys do the same.
    pub fn picture_hand(&mut self, ui: &Ui, rect: Rect, id: Id, palette: Palette) {
        let Some(film) = &self.film else { return };
        let held = self.moving.as_ref().map(|moving| moving.what);
        let held = held.filter(|held| held.crop().is_some()).or(film.crop());
        let crop = film.output.frame.crop;
        // How far the crop can go, in widths and heights of what is shown.
        let room = vec2(
            ((1.0 - crop.width) / crop.width) as f32,
            ((1.0 - crop.height) / crop.height) as f32,
        );
        let can = held.is_some() && room.max_elem() > 0.001;
        let sense = if can {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let response = ui.interact(rect, id, sense);
        if can && response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if can && response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        let name = if can {
            "Preview. Alt and the arrow keys move the crop"
        } else {
            "Preview"
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, name));
        focus_ring(ui, &response, rect, 14.0, palette.dim);
        take_arrows(ui, id);
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let Some(Held::Crop {
            id: edit,
            ratio,
            x,
            y,
        }) = held.filter(|_| can)
        else {
            return;
        };
        let moved = |by: Vec2| {
            let along = |at: f64, by: f32, room: f32| {
                if room > 0.001 {
                    (at - f64::from(by / room)).clamp(0.0, 1.0)
                } else {
                    at
                }
            };
            Held::Crop {
                id: edit,
                ratio,
                x: along(x, by.x, room.x),
                y: along(y, by.y, room.y),
            }
        };
        if response.has_focus() {
            let presses =
                |key| ui.input_mut(|input| input.count_and_consume_key(Modifiers::ALT, key)) as f64;
            let across = presses(Key::ArrowRight) - presses(Key::ArrowLeft);
            let down = presses(Key::ArrowDown) - presses(Key::ArrowUp);
            if across != 0.0 || down != 0.0 {
                let step = |at: f64, steps: f64, room: f32| {
                    if room > 0.001 {
                        (at + steps * CROP_NUDGE).clamp(0.0, 1.0)
                    } else {
                        at
                    }
                };
                let what = Held::Crop {
                    id: edit,
                    ratio,
                    x: step(x, across, room.x),
                    y: step(y, down, room.y),
                };
                return self.hold(what, true);
            }
        }
        let by_mouse = self.moving.as_ref().is_some_and(|m| !m.by_keys);
        if response.drag_started() {
            self.hold(moved(response.drag_delta() / rect.size()), false);
        } else if by_mouse && response.dragged() && response.drag_delta() != Vec2::ZERO {
            self.moving = Some(Moving {
                what: moved(response.drag_delta() / rect.size()),
                by_keys: false,
            });
            self.refresh();
        } else if by_mouse && response.drag_stopped() {
            self.let_go();
        }
    }

    pub fn start_rewording(&mut self, id: EditId, label: &str) {
        self.rewording = Some(Rewording {
            id,
            text: label.into(),
            fresh: true,
        });
    }

    /// The label of a chip as a place to type. Enter or clicking away makes the change, Escape leaves it.
    pub fn reword(&mut self, ui: &mut Ui, place: Rect, palette: Palette) {
        let Some(rewording) = &mut self.rewording else {
            return;
        };
        let id = ui.scope_id().with("reword");
        if rewording.fresh {
            let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
            let all = CCursorRange::two(
                eframe::egui::text::CCursor::default(),
                eframe::egui::text::CCursor::new(rewording.text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        let edit = TextEdit::singleline(&mut rewording.text)
            .id(id)
            .font(Weight::Medium.size(14.0))
            .text_color(palette.ink)
            .frame(Frame::NONE)
            .char_limit(LONGEST_LABEL)
            .align(Align2::LEFT_CENTER)
            .min_size(place.size())
            .desired_width(place.width());
        let response = ui.put(place, edit);
        let _ = response.clone().accessible_name("Change this edit");
        if std::mem::take(&mut rewording.fresh) || !response.lost_focus() {
            return;
        }
        let (id, text) = (rewording.id, rewording.text.clone());
        let (entered, left) = ui.input(|input| {
            (
                input.key_pressed(Key::Enter),
                input.key_pressed(Key::Escape),
            )
        });
        if left {
            self.message = None;
        } else {
            self.edit(|edits| edits.reword(id, &text));
            if entered && self.message.is_some() {
                // Another go at it.
                return response.request_focus();
            }
        }
        self.rewording = None;
    }
}
