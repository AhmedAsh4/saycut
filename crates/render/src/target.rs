//! Drawing, and getting the result back for the encoder. Buffers are made once and reused.

use crate::gpu::trouble;
use crate::look::{Look, Planes, Source, uniforms};
use crate::{Gpu, RenderError};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};

/// Frames the graphics card may work on while the encoder takes earlier ones.
const IN_FLIGHT: usize = 4;
/// Frames on their way to the graphics card. Without a limit a slow card gathers them by the hundred megabytes.
const LOADING: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// RGBA, for the preview, GIFs and stills.
    Rgba,
    /// NV12, for video encoders.
    Nv12,
}

struct Uploaded {
    source: Source,
    textures: Vec<wgpu::Texture>,
    bindings: wgpu::BindGroup,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    tools: Arc<Tools>,
    look: wgpu::Buffer,
    uploaded: Option<Uploaded>,
    /// The buffers frames go to the card in, oldest first.
    loading: VecDeque<Waiting>,
    /// The card says what went wrong on the thread that asked, so a renderer stays where it was made.
    stays: PhantomData<*const ()>,
}

struct Part {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    offset: u64,
    stride: u32,
}

/// Where a plane is in a buffer.
struct Rows {
    offset: u64,
    /// Bytes of picture in a row. The card wants `stride` of them.
    wide: usize,
    high: usize,
    stride: u32,
}

struct Waiting {
    buffer: wgpu::Buffer,
    submission: wgpu::SubmissionIndex,
    mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

/// Somewhere to draw, plus the buffers its pixels come back in.
pub struct Target {
    kind: TargetKind,
    parts: Vec<Part>,
    bytes: u64,
    free: Vec<wgpu::Buffer>,
    waiting: VecDeque<Waiting>,
}

/// What every renderer on one graphics card shares. Building a pipeline takes far longer than using it, so each
/// is made once, when it is first needed.
#[derive(Debug)]
pub(crate) struct Tools {
    shader: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    pipelines: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    rgb: OnceLock<wgpu::RenderPipeline>,
    y: OnceLock<wgpu::RenderPipeline>,
    uv: OnceLock<wgpu::RenderPipeline>,
}

#[derive(Debug, Clone, Copy)]
enum Pass {
    Rgb,
    Y,
    Uv,
}

impl Tools {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("picture.wgsl"));
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("picture"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                texture(2),
                texture(3),
                texture(4),
            ],
        });
        let pipelines = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("picture"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        Self {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            shader,
            layout,
            pipelines,
            rgb: OnceLock::new(),
            y: OnceLock::new(),
            uv: OnceLock::new(),
        }
    }

    fn pipeline(&self, device: &wgpu::Device, pass: Pass) -> &wgpu::RenderPipeline {
        let (slot, entry, format) = match pass {
            Pass::Rgb => (&self.rgb, "to_rgb", wgpu::TextureFormat::Rgba8Unorm),
            Pass::Y => (&self.y, "to_y", wgpu::TextureFormat::R8Unorm),
            Pass::Uv => (&self.uv, "to_uv", wgpu::TextureFormat::Rg8Unorm),
        };
        slot.get_or_init(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&self.pipelines),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some("cover"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

impl Renderer {
    pub fn new(gpu: &Gpu) -> Self {
        // Whatever happened before is not this renderer's doing.
        trouble();
        let device = &gpu.device;
        Self {
            tools: gpu
                .tools
                .get_or_init(|| Arc::new(Tools::new(device)))
                .clone(),
            look: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("look"),
                size: size_of::<[f32; 36]>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            uploaded: None,
            loading: VecDeque::new(),
            stays: PhantomData,
            device: device.clone(),
            queue: gpu.queue.clone(),
        }
    }

    /// Builds what a preview needs ahead of time, so the first picture doesn't wait for it.
    pub fn warm_up(&self) {
        self.tools.pipeline(&self.device, Pass::Rgb);
    }

    /// Copies a decoded frame to the graphics card. It stays there until the next one.
    pub fn upload(&mut self, planes: &Planes<'_>) -> Result<(), RenderError> {
        let source = Source {
            width: planes.width,
            height: planes.height,
            layout: planes.layout,
            colour: planes.colour,
            stored: planes.stored,
        };
        let same = |u: &Uploaded| {
            (u.source.width, u.source.height, u.source.layout)
                == (source.width, source.height, source.layout)
        };
        let uploaded = match self.uploaded.take() {
            Some(old) if same(&old) => Uploaded { source, ..old },
            _ => self.allocate(source),
        };
        let mut bytes = 0;
        let rows: Vec<Rows> = uploaded
            .textures
            .iter()
            .map(|texture| {
                let wide = texture.width() * texture.format().block_copy_size(None).unwrap_or(1);
                let stride = wide.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
                let offset = bytes;
                bytes += u64::from(stride) * u64::from(texture.height());
                Rows {
                    offset,
                    wide: wide as usize,
                    high: texture.height() as usize,
                    stride,
                }
            })
            .collect();
        let buffer = self.loader(bytes)?;
        {
            let mut memory = buffer.get_mapped_range_mut(..).map_err(|e| lost(&e))?;
            for (rows, plane) in rows.iter().zip(planes.planes.iter().flatten()) {
                let mut at = rows.offset as usize;
                for line in plane.data.chunks(plane.stride as usize).take(rows.high) {
                    let line = line.get(..rows.wide).ok_or_else(|| lost(&"a short row"))?;
                    memory.slice(at..at + rows.wide).copy_from_slice(line);
                    at += rows.stride as usize;
                }
            }
        }
        buffer.unmap();
        let mut commands = self.device.create_command_encoder(&Default::default());
        for (texture, rows) in uploaded.textures.iter().zip(&rows) {
            commands.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: rows.offset,
                        bytes_per_row: Some(rows.stride),
                        rows_per_image: None,
                    },
                },
                texture.as_image_copy(),
                texture.size(),
            );
        }
        let submission = self.queue.submit([commands.finish()]);
        let (sender, mapped) = channel();
        buffer.map_async(wgpu::MapMode::Write, .., move |result| {
            // The receiver is gone when the video was closed.
            let _ = sender.send(result);
        });
        self.loading.push_back(Waiting {
            buffer,
            submission,
            mapped,
        });
        self.uploaded = Some(uploaded);
        Ok(())
    }

    /// A buffer to write a frame in. Waits for the card when it is behind.
    fn loader(&mut self, bytes: u64) -> Result<wgpu::Buffer, RenderError> {
        self.loading.retain(|old| old.buffer.size() == bytes);
        if self.loading.len() >= LOADING
            && let Some(oldest) = self.loading.pop_front()
        {
            return self.ready(oldest);
        }
        Ok(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        }))
    }

    /// Waits until the card is done with a buffer and it can be read or written here.
    fn ready(&self, waiting: Waiting) -> Result<wgpu::Buffer, RenderError> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(waiting.submission),
                timeout: None,
            })
            .map_err(|e| lost(&e))?;
        self.check()?;
        let mapped = waiting.mapped.recv().map_err(|e| lost(&e))?;
        mapped.map_err(|e| lost(&e))?;
        Ok(waiting.buffer)
    }

    /// Lets go of the buffers. The uploaded frame stays, and can still be drawn.
    pub fn rest(&mut self) {
        self.loading.clear();
    }

    fn allocate(&self, source: Source) -> Uploaded {
        let textures: Vec<wgpu::Texture> = source
            .layout
            .formats()
            .iter()
            .enumerate()
            .map(|(i, &format)| {
                let half = |side: u32| if i == 0 { side } else { side.div_ceil(2) };
                let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
                self.texture(half(source.width), half(source.height), format, usage)
            })
            .collect();
        let views: Vec<wgpu::TextureView> = textures
            .iter()
            .map(|t| t.create_view(&Default::default()))
            .collect();
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let view = |i: usize| wgpu::BindingResource::TextureView(&views[i.min(views.len() - 1)]);
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("picture"),
            layout: &self.tools.layout,
            entries: &[
                entry(0, self.look.as_entire_binding()),
                entry(1, wgpu::BindingResource::Sampler(&self.tools.sampler)),
                entry(2, view(0)),
                entry(3, view(1)),
                entry(4, view(2)),
            ],
        });
        Uploaded {
            source,
            textures,
            bindings,
        }
    }

    fn texture(
        &self,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    /// `size` must be even for NV12, which every size from core is.
    pub fn target(&self, kind: TargetKind, size: (u32, u32)) -> Target {
        let shapes: &[(u32, u32, u32, wgpu::TextureFormat)] = match kind {
            TargetKind::Rgba => &[(size.0, size.1, 4, wgpu::TextureFormat::Rgba8Unorm)],
            TargetKind::Nv12 => &[
                (size.0, size.1, 1, wgpu::TextureFormat::R8Unorm),
                (size.0 / 2, size.1 / 2, 2, wgpu::TextureFormat::Rg8Unorm),
            ],
        };
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING;
        let mut bytes = 0;
        let parts = shapes
            .iter()
            .map(|&(width, height, pixel, format)| {
                let texture = self.texture(width, height, format, usage);
                let stride = (width * pixel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
                let offset = bytes;
                bytes += u64::from(stride) * u64::from(height);
                Part {
                    view: texture.create_view(&Default::default()),
                    texture,
                    offset,
                    stride,
                }
            })
            .collect();
        Target {
            kind,
            parts,
            bytes,
            free: Vec::new(),
            waiting: VecDeque::new(),
        }
    }

    /// A picture for the preview, which never leaves the graphics card.
    pub fn canvas(&self, size: (u32, u32)) -> wgpu::Texture {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        self.texture(size.0, size.1, wgpu::TextureFormat::Rgba8Unorm, usage)
    }

    /// Draws the uploaded frame on a `canvas`, with the same pass an export uses.
    pub fn show(&self, look: &Look, canvas: &wgpu::TextureView) -> Result<(), RenderError> {
        let mut commands = self.device.create_command_encoder(&Default::default());
        self.paint(look, &mut commands, [(canvas, Pass::Rgb)])?;
        self.queue.submit([commands.finish()]);
        self.check()
    }

    /// Fails once for whatever the card refused since the last time.
    fn check(&self) -> Result<(), RenderError> {
        trouble().map_or(Ok(()), |why| Err(RenderError::Lost(why.into())))
    }

    fn paint<'a>(
        &self,
        look: &Look,
        commands: &mut wgpu::CommandEncoder,
        onto: impl IntoIterator<Item = (&'a wgpu::TextureView, Pass)>,
    ) -> Result<(), RenderError> {
        let uploaded = self
            .uploaded
            .as_ref()
            .ok_or_else(|| RenderError::Lost("no picture".into()))?;
        let numbers = uniforms(&uploaded.source, look).map(f32::to_ne_bytes);
        self.queue
            .write_buffer(&self.look, 0, numbers.as_flattened());
        for (view, kind) in onto {
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(self.tools.pipeline(&self.device, kind));
            pass.set_bind_group(0, &uploaded.bindings, &[]);
            pass.draw(0..3, 0..1);
        }
        Ok(())
    }

    /// Draws the uploaded frame. Call `Target::read` once `is_full`, and until it is empty at the end.
    pub fn draw(&self, look: &Look, target: &mut Target) -> Result<(), RenderError> {
        let mut commands = self.device.create_command_encoder(&Default::default());
        let passes: &[Pass] = match target.kind {
            TargetKind::Rgba => &[Pass::Rgb],
            TargetKind::Nv12 => &[Pass::Y, Pass::Uv],
        };
        let views = target.parts.iter().map(|part| &part.view);
        self.paint(look, &mut commands, views.zip(passes.iter().copied()))?;
        let buffer = target.free.pop().unwrap_or_else(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pixels"),
                size: target.bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });
        for part in &target.parts {
            commands.copy_texture_to_buffer(
                part.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: part.offset,
                        bytes_per_row: Some(part.stride),
                        rows_per_image: None,
                    },
                },
                part.texture.size(),
            );
        }
        let submission = self.queue.submit([commands.finish()]);
        let (sender, mapped) = channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            // The receiver is gone only when the export was cancelled.
            let _ = sender.send(result);
        });
        target.waiting.push_back(Waiting {
            buffer,
            submission,
            mapped,
        });
        Ok(())
    }

    /// Hands over the oldest drawn frame as (pixels, stride) per plane. `None` when nothing is waiting.
    pub fn read<T>(
        &self,
        target: &mut Target,
        take: impl FnOnce(&[(&[u8], usize)]) -> T,
    ) -> Result<Option<T>, RenderError> {
        let Some(waiting) = target.waiting.pop_front() else {
            return Ok(None);
        };
        let buffer = self.ready(waiting)?;
        let taken = {
            let pixels = buffer.get_mapped_range(..).map_err(|e| lost(&e))?;
            let planes: Vec<(&[u8], usize)> = target
                .parts
                .iter()
                .map(|p| {
                    let size = p.stride as usize * p.texture.height() as usize;
                    (&pixels[p.offset as usize..][..size], p.stride as usize)
                })
                .collect();
            take(&planes)
        };
        buffer.unmap();
        target.free.push(buffer);
        Ok(Some(taken))
    }
}

fn lost(why: &dyn std::fmt::Display) -> RenderError {
    RenderError::Lost(why.to_string())
}

impl Target {
    /// Time to `read` before drawing again.
    pub fn is_full(&self) -> bool {
        self.waiting.len() >= IN_FLIGHT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_a_picture(gpu: &Gpu) -> Renderer {
        let mut renderer = Renderer::new(gpu);
        let grey = vec![128; 64 * 64];
        let plane = |stride| {
            Some(crate::Plane {
                data: &grey,
                stride,
            })
        };
        renderer
            .upload(&Planes {
                width: 64,
                height: 64,
                layout: crate::Layout::Nv12,
                colour: crate::Colour {
                    matrix: crate::Matrix::Bt709,
                    full_range: false,
                    light: crate::Light::Sdr,
                    wide: false,
                    chroma_centred: false,
                },
                stored: Default::default(),
                planes: [plane(64), plane(64), None],
            })
            .unwrap();
        renderer
    }

    fn draw(renderer: &mut Renderer, size: (u32, u32)) -> Result<(), RenderError> {
        let whole = saycut_core::Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let frame = saycut_core::Frame {
            orientation: Default::default(),
            crop: whole,
            picture: size,
            canvas: size,
        };
        let look = Look {
            frame,
            black_and_white: false,
            brightness: 1.0,
        };
        let mut target = renderer.target(TargetKind::Rgba, size);
        renderer.draw(&look, &mut target)?;
        renderer.read(&mut target, |_| ()).map(|_| ())
    }

    fn too_big(gpu: &Gpu) -> (u32, u32) {
        (gpu.device.limits().max_texture_dimension_2d + 2, 64)
    }

    #[test]
    fn a_picture_too_big_for_the_card_is_an_error_and_not_a_crash() {
        let gpu = Gpu::headless().unwrap();
        let drawn = draw(&mut with_a_picture(&gpu), too_big(&gpu));
        assert!(matches!(drawn, Err(RenderError::Lost(_))), "{drawn:?}");
    }

    #[test]
    fn trouble_elsewhere_does_not_stop_a_renderer() {
        let gpu = Gpu::headless().unwrap();
        let mut renderer = with_a_picture(&gpu);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let drawn = draw(&mut with_a_picture(&gpu), too_big(&gpu));
                assert!(drawn.is_err());
            });
        });
        assert_eq!(draw(&mut renderer, (64, 64)), Ok(()));
    }
}
