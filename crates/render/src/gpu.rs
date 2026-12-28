use crate::RenderError;
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

/// A graphics device without a window, for exports, agents and tests. The app passes in its own instead.
#[derive(Debug, Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    /// The first thing that went wrong on the card.
    pub(crate) trouble: Arc<OnceLock<String>>,
}

impl Gpu {
    /// Without a handler wgpu panics when the card refuses something, which would end the program.
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, name: String) -> Self {
        let trouble = Arc::new(OnceLock::new());
        let seen = trouble.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            // Only the first is kept. The rest usually follow from it.
            let _ = seen.set(match error {
                wgpu::Error::OutOfMemory { .. } => "out of memory".to_string(),
                _ => "it refused the picture".to_string(),
            });
        }));
        Self {
            device,
            queue,
            name,
            trouble,
        }
    }

    /// The fastest graphics card, or Windows' software renderer when there is none.
    pub fn headless() -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let request = |software: bool| {
            wait(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: software,
                ..Default::default()
            }))
        };
        let adapter = request(false)
            .or_else(|_| request(true))
            .map_err(|_| RenderError::NoGpu)?;
        let (device, queue) = wait(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("saycut"),
            required_features: Self::features(&adapter),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|_| RenderError::NoGpu)?;
        Ok(Self::new(device, queue, adapter.get_info().name))
    }

    /// What the renderer wants from a device: 16-bit textures, for 10-bit video.
    pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
        adapter.features() & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
    }
}

/// wgpu's native futures finish without help from an executor, so polling is enough.
fn wait<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            return value;
        }
        std::thread::yield_now();
    }
}
