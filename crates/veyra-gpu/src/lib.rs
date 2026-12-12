//! GPU rendering for Veyra through `wgpu`: a renderer that draws the
//! painter's display lists, and a presenter that shows frames in a window.

pub mod presenter;
pub mod webgl;
pub mod renderer;

pub use presenter::{GpuPresenter, Presented};
pub use renderer::{render_to_rgba, Renderer, TARGET_FORMAT};

/// Why the last `headless_device` call failed, if it did. `getContext` returns
/// null when no adapter is found, and that null used to be the only sign: the
/// loader message (`no Vulkan adapter`, a missing ICD) is what tells someone
/// that the machine has no driver, so it is kept here for tests and logs.
static LAST_DEVICE_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn last_device_error() -> Option<String> {
    LAST_DEVICE_ERROR.lock().ok().and_then(|e| e.clone())
}

fn remember_device_error(message: String) -> String {
    if std::env::var_os("VEYRA_DEBUG_GL").is_some() {
        eprintln!("[gl] {message}");
    }
    if let Ok(mut slot) = LAST_DEVICE_ERROR.lock() {
        *slot = Some(message.clone());
    }
    message
}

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
    .map_err(|e| remember_device_error(format!("no usable GPU adapter: {e}")))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("veyra headless"),
        required_limits: {
            // WebGL programs keep their plain uniforms in one read-only
            // storage block per stage, and three.js-style shaders bind more
            // textures than the WebGL 2 downlevel minimum.
            let a = adapter.limits();
            let mut l = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(a.clone());
            l.max_storage_buffers_per_shader_stage = a.max_storage_buffers_per_shader_stage.min(8);
            l.max_storage_buffer_binding_size = a.max_storage_buffer_binding_size.min(1 << 27);
            l.max_sampled_textures_per_shader_stage = a.max_sampled_textures_per_shader_stage.min(32);
            l.max_samplers_per_shader_stage = a.max_samplers_per_shader_stage.min(32);
            l.max_bindings_per_bind_group = a.max_bindings_per_bind_group.min(640);
            l
        },
        ..Default::default()
    }))
    .map_err(|e| remember_device_error(format!("cannot open the GPU device: {e}")))?;
    Ok((device, queue, format!("{} ({:?})", info.name, info.backend)))
}
