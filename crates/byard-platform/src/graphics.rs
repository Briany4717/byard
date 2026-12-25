//! The graphics instance of a program and the surface of its first window.
//!
//! Vulkan, Metal and Direct3D answer for nearly every computer, and opening
//! OpenGL beside them takes the driver time and memory that nothing uses then.
//! So it is opened for a computer whose GPU none of them drives.

use wgpu::{Backends, DeviceType, Instance, InstanceDescriptor, Surface};

/// The instance a program begins with: the backends `WGPU_BACKEND` names, or
/// every one but OpenGL.
pub(crate) fn instance() -> Instance {
    let mut descriptor = InstanceDescriptor::new_without_display_handle_from_env();
    if Backends::from_env().is_none() && has_opengl() {
        descriptor.backends = Backends::PRIMARY;
    }
    Instance::new(descriptor)
}

/// Whether OpenGL is among what this program was built with.
const fn has_opengl() -> bool {
    Instance::enabled_backend_features().contains(Backends::GL)
}

/// The surface `make` makes for the first window of a program. When no GPU that
/// `instance` knows can show it, `instance` becomes one that knows OpenGL too.
pub(crate) fn first_surface<E>(
    instance: &mut Instance,
    make: impl Fn(&Instance) -> Result<Surface<'static>, E>,
) -> Result<Surface<'static>, E> {
    let surface = make(instance);
    if Backends::from_env().is_some() || !has_opengl() {
        return surface;
    }
    if let Ok(shown) = &surface
        && pollster::block_on(instance.enumerate_adapters(Backends::PRIMARY))
            .iter()
            .any(|adapter| {
                is_gpu(adapter.get_info().device_type) && adapter.is_surface_supported(shown)
            })
    {
        return surface;
    }
    // The window can have one surface at a time.
    drop(surface);
    *instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    make(instance)
}

/// Whether an adapter of `kind` is a GPU, and not a program that stands for one,
/// which an older GPU is faster than through OpenGL.
const fn is_gpu(kind: DeviceType) -> bool {
    !matches!(kind, DeviceType::Cpu)
}
