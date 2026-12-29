//! Saycut: a video editor where you type the edit.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bench;
mod canvas;
mod editor;
mod film;
mod handed;
mod hands;
mod latest;
mod news;
mod platform;
mod preview;
mod sound;
#[cfg(test)]
mod tests;
mod theme;
mod thinking;
mod thumbnails;
mod widgets;
mod window;

use eframe::egui::ViewportBuilder;
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::wgpu;
use saycut_render::Gpu;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    let started = match platform::missing_library() {
        Some(library) => Err(format!("{library} is missing. Install Saycut again.")),
        None => run().map_err(|_| "Saycut couldn't use this computer's graphics card.".into()),
    };
    let Err(why) = started else {
        return ExitCode::SUCCESS;
    };
    // There is no window to say it in.
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Saycut")
        .set_description(why)
        .show();
    ExitCode::FAILURE
}

fn run() -> eframe::Result {
    let video = std::env::args_os().nth(1).map(PathBuf::from);
    let video = video.map(|path| std::path::absolute(&path).unwrap_or(path));
    // Started with a video, this runs in the video's folder, and Windows looks for libraries there too.
    if let Ok(program) = std::env::current_exe()
        && let Some(folder) = program.parent()
    {
        // Failing changes nothing for an installed program: its own folder is searched first.
        let _ = std::env::set_current_dir(folder);
    }
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Saycut")
            .with_inner_size(window::SIZE)
            .with_min_inner_size(window::SMALLEST)
            .with_decorations(false)
            .with_icon(theme::window_icon()),
        centered: true,
        system_font_fallback: false,
        wgpu_options: graphics(),
        ..Default::default()
    };
    eframe::run_native(
        "saycut",
        options,
        Box::new(|context| Ok(Box::new(app::Saycut::new(context, video)?))),
    )
}

/// One graphics device for the window, the preview and the export.
fn graphics() -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if cfg!(windows) {
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
    }
    // The window library has the list already. Choosing from it saves asking every card a second time.
    setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
        let fits = |adapter: &&wgpu::Adapter| {
            surface.is_none_or(|surface| adapter.is_surface_supported(surface))
        };
        let best = adapters.iter().filter(fits).min_by_key(|adapter| {
            match adapter.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
                // Windows' software renderer.
                wgpu::DeviceType::Cpu => 3,
            }
        });
        best.cloned().ok_or_else(|| "no graphics card".into())
    }));
    setup.device_descriptor = Arc::new(|adapter| wgpu::DeviceDescriptor {
        label: Some("saycut"),
        required_features: Gpu::features(adapter),
        required_limits: adapter.limits(),
        ..Default::default()
    });
    WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}
