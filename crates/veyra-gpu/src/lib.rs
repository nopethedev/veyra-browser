//! GPU rendering for Veyra through `wgpu`: a renderer that draws the
//! painter's display lists, and a presenter that shows frames in a window.

pub mod presenter;
pub mod webgl;
pub mod renderer;

pub use presenter::{GpuPresenter, Presented};
pub use renderer::{render_to_rgba, Renderer, TARGET_FORMAT};

/// A headless device (no window), for offscreen rendering and comparisons.
pub fn headless_device() -> Result<(wgpu::Device, wgpu::Queue, String), String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    if std::env::var_os("WGPU_BACKEND").is_none() {
        desc.backends = wgpu::Backends::PRIMARY | wgpu::Backends::GL;
    }
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .map_err(|e| format!("no usable GPU adapter: {e}"))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("veyra headless"),
        required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .map_err(|e| format!("cannot open the GPU device: {e}"))?;
    Ok((device, queue, format!("{} ({:?})", info.name, info.backend)))
}
