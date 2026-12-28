use crate::RenderError;
use crate::target::Tools;
use std::cell::Cell;
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

thread_local! {
    /// What the card last refused to do for this thread. It says so on the thread that asked, so a renderer never
    /// stops for somebody else's trouble, such as the window's when it changes size while the card is busy.
    static TROUBLE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// What went wrong on this thread since the last time this was asked.
pub(crate) fn trouble() -> Option<&'static str> {
    TROUBLE.take()
}

/// A graphics device without a window, for exports, agents and tests. The app passes in its own instead.
#[derive(Debug, Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    pub(crate) tools: Arc<OnceLock<Arc<Tools>>>,
}

impl Gpu {
    /// Without a handler wgpu panics when the card refuses something, which would end the program.
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, name: String) -> Self {
        device.on_uncaptured_error(Arc::new(|error: wgpu::Error| {
            TROUBLE.set(Some(match error {
                wgpu::Error::OutOfMemory { .. } => "out of memory",
                _ => "it refused the picture",
            }));
        }));
        Self {
            device,
            queue,
            name,
            tools: Arc::default(),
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
