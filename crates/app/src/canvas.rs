//! Pictures that stay on the graphics card: drawn by a worker, shown by the window.

use eframe::egui::TextureId;
use eframe::egui::mutex::RwLock;
use eframe::egui_wgpu::{self, RenderState};
use eframe::wgpu;
use saycut_render::Renderer;
use std::sync::Arc;

pub struct Canvas {
    pub size: (u32, u32),
    pub id: TextureId,
    pub view: wgpu::TextureView,
    window: Arc<RwLock<egui_wgpu::Renderer>>,
}

impl Canvas {
    pub fn new(renderer: &Renderer, window: &RenderState, size: (u32, u32)) -> Self {
        let view = renderer.canvas(size).create_view(&Default::default());
        let id = window.renderer.write().register_native_texture(
            &window.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        Self {
            size,
            id,
            view,
            window: window.renderer.clone(),
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.window.write().free_texture(&self.id);
    }
}

/// Canvases of one size, used again and again. One that only the pool still holds is free.
#[derive(Default)]
pub struct Pool(Vec<Arc<Canvas>>);

impl Pool {
    /// Lets go of the free ones.
    pub fn shrink(&mut self) {
        self.0.retain(|canvas| Arc::strong_count(canvas) > 1);
    }

    /// A free canvas, or `None` while all of them are waiting to be shown.
    pub fn free(
        &mut self,
        most: usize,
        make: impl Fn() -> Canvas,
        size: (u32, u32),
    ) -> Option<Arc<Canvas>> {
        self.0.retain(|canvas| canvas.size == size);
        if let Some(canvas) = self.0.iter().find(|canvas| Arc::strong_count(canvas) == 1) {
            return Some(canvas.clone());
        }
        (self.0.len() < most).then(|| {
            let canvas = Arc::new(make());
            self.0.push(canvas.clone());
            canvas
        })
    }
}
