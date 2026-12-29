//! The whole window, without a screen: real mouse and key events go in, and what a screen reader sees comes out.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::app::Saycut;
use crate::film::Play;
use crate::window::SIZE;
use eframe::App;
use eframe::egui::accesskit::{self, Action as Asked, ActionRequest, Node, NodeId, Role, TreeId};
use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, pos2, vec2,
};
use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuConfiguration};
use eframe::wgpu;
use saycut_core::{Action, Effect, Fit, PastEnd, Ratio};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::Command;
use std::sync::Mutex;
use std::task::{self, Poll, Waker};
use std::thread::sleep;
use std::time::{Duration, Instant};

const SECOND: i64 = 1_000_000;
const FRAME: f64 = 1.0 / 60.0;
static MAKING: Mutex<()> = Mutex::new(());

/// Ten seconds, a keyframe every second.
fn video() -> PathBuf {
    let path = std::env::temp_dir().join("saycut-window-test.mp4");
    let _one_at_a_time = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    if !path.exists() {
        let part = std::env::temp_dir().join(format!("saycut-part-{}.mp4", std::process::id()));
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=640x360:r=30:d=10")
            .args(["-f", "lavfi", "-i", "sine=d=10", "-pix_fmt", "yuv420p"])
            .args(["-c:v", "libx264", "-g", "30", "-c:a", "aac"])
            .arg(&part)
            .status();
        assert!(made.expect("these tests need ffmpeg on PATH").success());
        std::fs::rename(part, &path).unwrap();
    }
    path
}

fn wait<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(done) = future
            .as_mut()
            .poll(&mut task::Context::from_waker(Waker::noop()))
        {
            return done;
        }
    }
}

struct Window {
    context: Context,
    app: Saycut,
    frame: eframe::Frame,
    time: f64,
    mouse: Pos2,
    held: Modifiers,
    nodes: Vec<(NodeId, Node)>,
    focus: NodeId,
}

impl Window {
    fn open(path: &Path) -> Self {
        let context = Context::default();
        context.enable_accesskit();
        let config = WgpuConfiguration::default();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let state = RenderState::create(&config, &instance, None, RendererOptions::default());
        let mut creation = eframe::CreationContext::_new_kittest(context.clone());
        creation.wgpu_render_state = Some(wait(state).unwrap());
        let app = Saycut::new(&creation, Some(path.into())).unwrap();
        let mut window = Self {
            context,
            app,
            frame: eframe::Frame::_new_kittest(),
            time: 0.0,
            mouse: pos2(5.0, 300.0),
            held: Modifiers::NONE,
            nodes: Vec::new(),
            focus: NodeId(0),
        };
        window.until(|app| app.film.is_some());
        window.settle();
        window
    }

    fn step(&mut self, mut events: Vec<Event>) {
        events.insert(0, Event::ModifiersChanged(self.held));
        self.time += FRAME;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::from(SIZE))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&self.context, &mut input);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut output = self.context.run_ui(input, |ui| {
            app.logic(&ui.ctx().clone(), frame);
            app.ui(ui, frame);
        });
        // There is no screen to put them on.
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        (self.nodes, self.focus) = (update.nodes, update.focus);
    }

    fn until(&mut self, ready: impl Fn(&Saycut) -> bool) {
        let started = Instant::now();
        while !ready(&self.app) {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "waited too long"
            );
            self.step(Vec::new());
            sleep(Duration::from_millis(2));
        }
    }

    fn settle(&mut self) {
        self.step(Vec::new());
        self.until(Saycut::is_settled);
        self.step(Vec::new());
    }

    fn node(&self, name: &str) -> (NodeId, &Node) {
        let named = |node: &Node| node.label() == Some(name) || node.value() == Some(name);
        let found = self.nodes.iter().find(|(_, node)| named(node));
        let found = found.unwrap_or_else(|| panic!("no {name:?} in {:?}", self.names()));
        (found.0, &found.1)
    }

    fn names(&self) -> Vec<String> {
        let name = |(_, node): &(NodeId, Node)| Some(node.label().or(node.value())?.to_string());
        self.nodes.iter().filter_map(name).collect()
    }

    fn centre(&self, name: &str) -> Pos2 {
        let bounds = self.node(name).1.bounds().unwrap();
        pos2(
            (bounds.x0 + bounds.x1) as f32 / 2.0,
            (bounds.y0 + bounds.y1) as f32 / 2.0,
        )
    }

    fn button(&mut self, pressed: bool) {
        self.step(vec![Event::PointerButton {
            pos: self.mouse,
            button: PointerButton::Primary,
            pressed,
            modifiers: self.held,
        }]);
    }

    fn move_to(&mut self, to: Pos2) {
        self.mouse = to;
        self.step(vec![Event::PointerMoved(to)]);
    }

    fn click(&mut self, name: &str) {
        self.move_to(self.centre(name));
        self.button(true);
        self.button(false);
        // Two clicks in a row aren't a double click.
        self.time += 1.0;
        self.settle();
    }

    /// Presses, and moves in a few steps like a hand does.
    fn take(&mut self, name: &str, by: Vec2) {
        let from = self.centre(name);
        self.move_to(from);
        self.button(true);
        for i in 1..=5 {
            self.move_to(from + by * (i as f32 / 5.0));
        }
        self.settle();
    }

    fn drag(&mut self, name: &str, by: Vec2) {
        self.take(name, by);
        self.button(false);
        self.settle();
    }

    fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn key(&mut self, held: Modifiers, key: Key) {
        self.held = held;
        let mut events = vec![Self::key_event(key, true, held)];
        // Keyboards send the letter as well.
        if !held.command && !held.alt {
            match key {
                Key::Space => events.push(Event::Text(" ".into())),
                _ if key.name().len() == 1 => events.push(Event::Text(key.name().to_lowercase())),
                _ => {}
            }
        }
        self.step(events);
        self.step(vec![Self::key_event(key, false, held)]);
        self.held = Modifiers::NONE;
        self.step(Vec::new());
    }

    fn press(&mut self, key: Key) {
        self.key(Modifiers::NONE, key);
    }

    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            self.step(vec![Event::Text(letter.into())]);
        }
    }

    /// The name of what has the keyboard.
    fn on(&self) -> String {
        let node = self.nodes.iter().find(|(id, _)| *id == self.focus);
        let name = node.and_then(|(_, node)| node.label().or(node.value()));
        name.unwrap_or("nothing").into()
    }

    fn tab_to(&mut self, name: &str) {
        for _ in 0..40 {
            if self.on() == name {
                return;
            }
            self.press(Key::Tab);
        }
        panic!("the Tab key never gets to {name:?}");
    }

    fn chips(&self) -> Vec<String> {
        let film = self.app.film.as_ref().unwrap();
        film.edits.chips().into_iter().map(|c| c.label).collect()
    }

    fn at(&self) -> i64 {
        self.app.film.as_ref().unwrap().at
    }

    fn length(&self) -> i64 {
        self.app.film.as_ref().unwrap().timeline.duration()
    }

    fn apply(&mut self, actions: &[Action]) {
        self.app.edit(|edits| edits.apply(actions, PastEnd::Clamp));
        self.settle();
    }

    fn crop(&self) -> (f64, f64) {
        let crop = self.app.film.as_ref().unwrap().output.frame.crop;
        (
            crop.x / (1.0 - crop.width).max(1e-9),
            crop.y / (1.0 - crop.height).max(1e-9),
        )
    }
}

fn reframe(ratio: Ratio, x: f64) -> Action {
    Action::Reframe {
        ratio,
        fit: Fit::Crop,
        x,
        y: 0.5,
    }
}

#[test]
fn dragging_an_end_trims() {
    let mut window = Window::open(&video());
    // 900 points for ten seconds, without the handles.
    let second = (SIZE[0] - 220.0 - 24.0) / 10.0;
    window.drag("Start", vec2(second * 2.0, 0.0));
    assert_eq!(window.chips(), ["Cut first 2s"]);
    window.drag("End", vec2(second * -3.0, 0.0));
    assert_eq!(window.chips(), ["Cut first 2s", "Cut last 3s"]);
    assert_eq!(window.length(), 5 * SECOND);

    // Held, the whole video is there again and nothing has changed yet.
    window.take("Start", vec2(second, 0.0));
    assert_eq!(window.length(), 5 * SECOND);
    let film = window.app.film.as_ref().unwrap();
    assert_eq!(film.picture.at / SECOND, 3);
    window.button(false);
    window.settle();
    assert_eq!(window.chips(), ["Cut first 3s", "Cut last 3s"]);

    // Escape puts it back, and one undo takes back one drag.
    window.take("Start", vec2(second, 0.0));
    window.press(Key::Escape);
    window.button(false);
    window.settle();
    assert_eq!(window.chips(), ["Cut first 3s", "Cut last 3s"]);
    window.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(window.chips(), ["Cut first 2s", "Cut last 3s"]);

    // All the way out, although the window ends long before that.
    window.drag("Start", vec2(-95.0, 0.0));
    assert_eq!(window.chips(), ["Cut last 3s"]);
    // A press that moves nothing edits nothing.
    let version = window.app.film.as_ref().unwrap().version;
    window.click("End");
    assert_eq!(window.app.film.as_ref().unwrap().version, version);
}

#[test]
fn ends_work_with_the_keyboard() {
    let mut window = Window::open(&video());
    window.tab_to("Start");
    for _ in 0..3 {
        window.press(Key::ArrowRight);
    }
    window.settle();
    assert_eq!(window.chips(), ["Cut first 0.3s"]);
    assert_eq!(window.on(), "Start");
    // Held down, it is one edit.
    let press = Window::key_event(Key::ArrowRight, true, Modifiers::NONE);
    for _ in 0..7 {
        window.step(vec![press.clone()]);
    }
    assert_eq!(window.chips(), ["Cut first 0.3s"]);
    window.step(vec![Window::key_event(
        Key::ArrowRight,
        false,
        Modifiers::NONE,
    )]);
    window.settle();
    assert_eq!(window.chips(), ["Cut first 1s"]);
    window.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(window.chips(), ["Cut first 0.3s"]);

    // What a screen reader sends.
    let (id, node) = window.node("End");
    assert!(node.supports_action(Asked::Decrement));
    assert_eq!(node.role(), Role::Slider);
    window.step(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Asked::Decrement,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    })]);
    window.settle();
    assert_eq!(window.chips(), ["Cut first 0.3s", "Cut last 0.1s"]);
}

#[test]
fn dragging_the_picture_moves_the_crop() {
    let mut window = Window::open(&video());
    window.drag("Preview", vec2(50.0, 0.0));
    assert!(window.chips().is_empty(), "nothing is cropped yet");
    window.apply(&[reframe(Ratio::Square, 0.5)]);
    let name = "Preview. Alt and the arrow keys move the crop";
    // To the right shows more of the left.
    window.drag(name, vec2(40.0, 0.0));
    let (x, y) = window.crop();
    assert!(x > 0.05 && x < 0.45, "{x}");
    assert!(y.abs() < 1e-9);
    let edit = window.app.film.as_ref().unwrap().edits.list()[0].kind;
    assert!(matches!(edit, saycut_core::EditKind::Reframe { x: at, .. } if (at - x).abs() < 0.01));
    window.drag(name, vec2(900.0, 0.0));
    assert_eq!(window.crop().0, 0.0);
    window.key(Modifiers::COMMAND, Key::Z);
    assert!((window.crop().0 - x).abs() < 1e-9);

    window.tab_to(name);
    window.key(Modifiers::ALT, Key::ArrowRight);
    window.settle();
    assert!((window.crop().0 - x - 0.02).abs() < 1e-6);
    assert_eq!(window.chips(), ["Square"]);
}

#[test]
fn a_chip_can_be_typed_over() {
    let mut window = Window::open(&video());
    let first = Action::Cut {
        from: 0,
        to: SECOND,
    };
    window.apply(&[first, Action::Speed { factor: 2.0 }]);
    window.click("Change 2x speed");
    assert_eq!(window.on(), "Change this edit");
    window.write("4x");
    window.press(Key::Enter);
    window.settle();
    assert_eq!(window.chips()[1], "4x speed");
    // Then the box is ready for more.
    assert_eq!(window.on(), "What to change");

    window.click("Change 4x speed");
    window.write("99");
    window.press(Key::Enter);
    assert_eq!(window.chips()[1], "4x speed");
    assert_eq!(window.on(), "Change this edit");
    window.node("Speed goes from 0.1x to 10x.");
    window.press(Key::Escape);
    assert_eq!(window.chips()[1], "4x speed");
    assert!(window.app.message.is_none() && window.app.rewording.is_none());

    // Clicking somewhere else is a yes too.
    window.tab_to("Change Cut 0:00 to 0:01");
    window.press(Key::Enter);
    window.write("first 3s");
    window.move_to(pos2(560.0, 30.0));
    window.button(true);
    window.button(false);
    window.settle();
    assert_eq!(window.chips()[0], "Cut first 3s");
}

#[test]
fn keys_play_and_step() {
    let mut window = Window::open(&video());
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.settle();
    assert_eq!(window.at() * 30 / SECOND, 2);
    window.press(Key::ArrowLeft);
    assert_eq!(window.at() * 30 / SECOND, 1);

    let playing = |window: &Window| window.app.film.as_ref().unwrap().play;
    window.press(Key::Space);
    window.until(|app| app.film.as_ref().unwrap().at > SECOND / 2);
    window.press(Key::Space);
    assert!(playing(&window) == Play::Paused);
    assert!(window.app.text.is_empty());

    // Letters are words, unless the video was chosen.
    window.press(Key::K);
    assert_eq!(window.app.text, "k");
    window.app.text.clear();
    window.click("Preview");
    assert_eq!(window.on(), "Preview");
    window.press(Key::L);
    window.until(|app| app.film.as_ref().unwrap().at > SECOND);
    let there = window.at();
    window.press(Key::J);
    window.until(move |app| app.film.as_ref().unwrap().at < there - SECOND / 4);
    window.press(Key::K);
    assert!(playing(&window) == Play::Paused);
    window.press(Key::J);
    window.until(|app| app.film.as_ref().unwrap().play == Play::Paused);
    assert_eq!(window.at(), 0);
    assert!(window.app.text.is_empty());
    // Any other letter starts a request.
    window.press(Key::M);
    window.press(Key::K);
    assert_eq!(window.app.text, "mk");
    assert_eq!(window.on(), "What to change");
}

#[test]
fn the_tab_key_gets_everywhere_and_everything_has_a_name() {
    let mut window = Window::open(&video());
    let first = Action::Cut {
        from: 0,
        to: SECOND,
    };
    window.apply(&[first, Action::Effect(Effect::FadeIn)]);
    window.app.message = Some("Can't do that one.".into());
    window.step(Vec::new());
    let start = window.on();
    assert_eq!(start, "What to change");
    let mut seen = Vec::new();
    loop {
        window.press(Key::Tab);
        if window.on() == start {
            break;
        }
        seen.push(window.on());
        assert!(seen.len() < 40, "{seen:?}");
    }
    assert_eq!(
        seen,
        [
            "Apply",
            "Undo",
            "Save",
            "Minimise",
            "Maximise",
            "Close",
            "Preview",
            "Play",
            "Playhead",
            "Start",
            "End",
            "Swap keep and cut: Cut 0:00 to 0:01",
            "Change Cut 0:00 to 0:01",
            "Remove Cut 0:00 to 0:01",
            "Change Fade in",
            "Remove Fade in",
        ]
    );
    // Whatever can be used has a name.
    for (_, node) in &window.nodes {
        let used = node.supports_action(Asked::Click) || node.supports_action(Asked::Focus);
        let named = node.label().or(node.value()).is_some();
        assert!(named || !used, "{node:?}");
    }
    let message = window.node("Can't do that one.").1;
    assert_eq!(message.live(), Some(accesskit::Live::Polite));
    window.node("saycut-window-test.mp4");
}
