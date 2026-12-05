//! GPU presentation through `wgpu` (Direct3D 12 on Windows, Vulkan or OpenGL
//! on Linux, Metal on macOS).
//!
//! The shell composes each frame (page pixels plus browser chrome) into a
//! `0x00RRGGBB` buffer. Without a GPU that buffer is handed to the window
//! system, which converts and copies it on the CPU every frame (GDI's
//! `StretchDIBits` on Windows, `XPutImage` on X11). Here the buffer is
//! uploaded into a texture and drawn by the GPU onto a swap chain that
//! presents in step with the display, so frames do not tear and the window
//! system's CPU copy disappears.
//!
//! The surface is created on the existing `minifb` window through its native
//! handle, so window creation, keyboard and mouse handling stay exactly as
//! they are. Anything that fails here makes the caller fall back to the CPU
//! path.

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use veyra_paint::DisplayList;

use crate::renderer::Renderer;

const SHADER: &str = r#"
@group(0) @binding(0) var frame: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole viewport.
    let x = f32((i << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(i & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // The frame is drawn 1:1, so each screen pixel reads exactly one texel.
    let size = vec2<i32>(textureDimensions(frame));
    let p = clamp(vec2<i32>(pos.xy), vec2<i32>(0, 0), size - vec2<i32>(1, 1));
    var rgb = textureLoad(frame, p, 0).rgb;
    // A frame the GPU painted holds gamma-encoded values in a plain texture;
    // an sRGB surface would encode them a second time.
    if (DECODE) {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

pub struct GpuPresenter {
    // Field order is drop order: the surface goes before the device and
    // instance it was created from.
    surface: wgpu::Surface<'static>,
    frame: Option<FrameTexture>,
    painted: Option<FrameTexture>,
    renderer: Option<Renderer>,
    pipeline: wgpu::RenderPipeline,
    painted_pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    config: wgpu::SurfaceConfiguration,
    texture_format: wgpu::TextureFormat,
    queue: wgpu::Queue,
    device: wgpu::Device,
    _instance: wgpu::Instance,
    adapter_info: String,
}

struct FrameTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

/// Outcome of one `present` call.
pub enum Presented {
    /// The frame is on screen.
    Shown,
    /// The window is minimised, hidden or being reconfigured: nothing was
    /// drawn, and the next frame should simply try again.
    Skipped,
}

impl GpuPresenter {
    /// Creates a GPU surface on `window`.
    ///
    /// # Safety
    ///
    /// `window` must outlive the returned presenter: the surface refers to
    /// its native handle. Drop the presenter before the window.
    pub unsafe fn new<W: HasWindowHandle + HasDisplayHandle>(
        window: &W,
        width: usize,
        height: usize,
    ) -> Result<GpuPresenter, String> {
        let window_handle = window.window_handle().map_err(|e| format!("no window handle: {e}"))?;
        let display_handle = window.display_handle().map_err(|e| format!("no display handle: {e}"))?;
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if std::env::var_os("WGPU_BACKEND").is_none() {
            desc.backends = wgpu::Backends::PRIMARY | wgpu::Backends::GL;
        }
        let instance = wgpu::Instance::new(desc);
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(display_handle.as_raw()),
                raw_window_handle: window_handle.as_raw(),
            })
        }
        .map_err(|e| format!("cannot create a GPU surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // A browser should not wake a laptop's discrete GPU.
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| format!("no usable GPU adapter: {e}"))?;
        let info = adapter.get_info();
        let adapter_info = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("veyra"),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("cannot open the GPU device: {e}"))?;

        let caps = surface.get_capabilities(&adapter);
        if caps.formats.is_empty() {
            return Err("the GPU cannot present to this window".into());
        }
        // Prefer a plain 8-bit surface: the page's pixels are already
        // gamma-encoded. An sRGB-only surface gets an sRGB texture, whose
        // decode on read cancels the surface's encode on write.
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);
        let texture_format = if surface_format.remove_srgb_suffix() != surface_format {
            wgpu::TextureFormat::Bgra8UnormSrgb
        } else {
            wgpu::TextureFormat::Bgra8Unorm
        };
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes[0]
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: width.max(1) as u32,
            height: height.max(1) as u32,
            present_mode,
            color_space: wgpu::SurfaceColorSpace::Auto,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: Vec::new(),
        };
        surface.configure(&device, &config);

        let decode = surface_format.remove_srgb_suffix() != surface_format;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("veyra frame"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("veyra present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make_pipeline = |decode: bool| {
            let source = SHADER.replace("DECODE", if decode { "true" } else { "false" });
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("veyra present"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("veyra present"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: surface_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // CPU frames upload into an sRGB texture on an sRGB surface, so the
        // hardware decodes them; GPU-painted frames need the shader to.
        let pipeline = make_pipeline(false);
        let painted_pipeline = make_pipeline(decode);
        Ok(GpuPresenter {
            surface,
            frame: None,
            painted: None,
            renderer: None,
            pipeline,
            painted_pipeline,
            layout,
            config,
            texture_format,
            queue,
            device,
            _instance: instance,
            adapter_info,
        })
    }

    /// The GPU and API in use, for the log.
    pub fn describe(&self) -> &str {
        &self.adapter_info
    }

    /// Uploads `buffer` (`0x00RRGGBB`, `width` x `height`) and shows it.
    pub fn present(&mut self, buffer: &[u32], width: usize, height: usize) -> Result<Presented, String> {
        let (w, h) = (width.max(1) as u32, height.max(1) as u32);
        if buffer.len() < (w as usize) * (h as usize) {
            return Err("frame buffer is smaller than the window".into());
        }
        if self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
        }
        self.upload(buffer, w, h);
        self.show(false)
    }

    /// Paints `list` (a whole window frame) on the GPU and shows it.
    pub fn present_list(&mut self, list: &DisplayList) -> Result<Presented, String> {
        let (w, h) = (list.width.max(1) as u32, list.height.max(1) as u32);
        if self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
        }
        let stale = self.painted.as_ref().map(|f| f.width != w || f.height != h).unwrap_or(true);
        if stale {
            let texture = Renderer::create_target(&self.device, w, h);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("veyra painted frame"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            self.painted = Some(FrameTexture { texture, bind_group, width: w, height: h });
        }
        let renderer = self.renderer.get_or_insert_with(|| Renderer::new(&self.device));
        let frame = self.painted.as_ref().expect("painted frame");
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        renderer.render(&self.device, &self.queue, list, &view);
        self.show(true)
    }

    fn show(&mut self, painted: bool) -> Result<Presented, String> {
        let target = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                // Show this frame, then rebuild the swap chain for the next.
                let shown = self.draw(t, painted);
                self.surface.configure(&self.device, &self.config);
                return shown;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(Presented::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(Presented::Skipped);
            }
            other => return Err(format!("cannot get the next frame: {other:?}")),
        };
        self.draw(target, painted)
    }

    fn upload(&mut self, buffer: &[u32], w: u32, h: u32) {
        let stale = self.frame.as_ref().map(|f| f.width != w || f.height != h).unwrap_or(true);
        if stale {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("veyra frame"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.texture_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("veyra frame"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            self.frame = Some(FrameTexture { texture, bind_group, width: w, height: h });
        }
        let frame = self.frame.as_ref().expect("frame texture");
        let pixels = &buffer[..(w as usize) * (h as usize)];
        // SAFETY: a `u32` slice is valid as bytes; `0x00RRGGBB` in little-endian
        // memory is B, G, R, 0, which is exactly a BGRA8 texel.
        let bytes = unsafe { std::slice::from_raw_parts(pixels.as_ptr() as *const u8, pixels.len() * 4) };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &frame.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    fn draw(&mut self, target: wgpu::SurfaceTexture, painted: bool) -> Result<Presented, String> {
        let frame = if painted { self.painted.as_ref() } else { self.frame.as_ref() };
        let Some(frame) = frame else {
            return Ok(Presented::Skipped);
        };
        let pipeline = if painted { &self.painted_pipeline } else { &self.pipeline };
        let view = target.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra present") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("veyra present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &frame.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(target);
        Ok(Presented::Shown)
    }
}
