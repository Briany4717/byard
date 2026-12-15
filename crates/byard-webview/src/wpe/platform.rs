//! `GObject` subclasses for Byard's windowless WPE platform.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::OnceLock;

use byard::render::{PlatformViewError, drm_fourcc};
use byard_core::render::external::DmaBufSupport;

use super::ffi::{Api, DisplayClass, GType, NULL, Object, Ptr, TypeQuery, ViewClass, api};
use super::frames::{buffers_changed, render_buffer};

static TYPES: OnceLock<Types> = OnceLock::new();
const DISPLAY_DATA: &std::ffi::CStr = c"byard-display-data";

struct Types {
    ime: GType,
    display: GType,
    view: GType,
    toplevel: GType,
}

struct DisplayData {
    api: &'static Api,
    device: Ptr,
    formats: Object,
}

impl Drop for DisplayData {
    fn drop(&mut self) {
        // SAFETY: this data owns the DRM device reference.
        unsafe { (self.api.wpe_drm_device_unref)(self.device) };
    }
}

pub(super) fn make_display(
    api: &'static Api,
    support: &DmaBufSupport,
) -> Result<Object, PlatformViewError> {
    let has_alpha = |fourcc| matches!(fourcc, drm_fourcc::ARGB8888 | drm_fourcc::ABGR8888);
    if !support.formats.iter().any(|&(fourcc, _)| has_alpha(fourcc)) {
        return Err(PlatformViewError::Unsupported(
            "WebView needs a Vulkan DMA-BUF format with alpha".into(),
        ));
    }
    // SAFETY: all GObject type registration and property initialization runs
    // on the WPE thread. Class and instance sizes are taken from WPE itself.
    unsafe {
        let types = TYPES.get_or_init(|| Types {
            ime: subclass(
                api,
                (api.wpe_input_method_context_get_type)(),
                c"ByardInputMethod",
                Some(super::ime::init),
            ),
            display: subclass(
                api,
                (api.wpe_display_get_type)(),
                c"ByardDisplay",
                Some(display_init),
            ),
            view: subclass(
                api,
                (api.wpe_view_get_type)(),
                c"ByardView",
                Some(view_init),
            ),
            toplevel: subclass(api, (api.wpe_toplevel_get_type)(), c"ByardToplevel", None),
        });
        let node = |path: &std::path::Path| {
            CString::new(path.as_os_str().as_bytes())
                .map_err(|_| PlatformViewError::Failed("invalid DRM node".into()))
        };
        let primary = node(&support.primary_node)?;
        let render = node(&support.render_node)?;
        let device = (api.wpe_drm_device_new)(primary.as_ptr(), render.as_ptr());
        if device.is_null() {
            return Err(PlatformViewError::Failed(
                "WPE WebKit could not use Byard's DRM device".into(),
            ));
        }
        let builder = (api.wpe_buffer_formats_builder_new)(device);
        // WPE_BUFFER_FORMAT_USAGE_RENDERING
        (api.wpe_buffer_formats_builder_append_group)(builder, device, 0);
        // The sampled alpha channel must be defined. XRGB and XBGR leave it
        // unused, and it can read as zero when Vulkan samples the buffer.
        for &(fourcc, modifier) in &support.formats {
            if has_alpha(fourcc) {
                (api.wpe_buffer_formats_builder_append_format)(builder, fourcc, modifier);
            }
        }
        let Some(formats) = Object::from_full(api, (api.wpe_buffer_formats_builder_end)(builder))
        else {
            (api.wpe_drm_device_unref)(device);
            return Err(PlatformViewError::Failed(
                "WPE WebKit rejected the DRM formats".into(),
            ));
        };
        let data = Box::new(DisplayData {
            api,
            device,
            formats,
        });
        let display = Object::from_full(
            api,
            (api.g_object_new)(types.display, null::<libc::c_char>()),
        )
        .ok_or_else(|| {
            PlatformViewError::Failed("WPE WebKit could not create ByardDisplay".into())
        })?;
        (api.g_object_set_data_full)(
            display.ptr(),
            DISPLAY_DATA.as_ptr(),
            Box::into_raw(data).cast(),
            Some(drop_display_data),
        );
        if (api.wpe_display_connect)(display.ptr(), null_mut()) == 0 {
            return Err(PlatformViewError::Failed(
                "WPE WebKit could not connect ByardDisplay".into(),
            ));
        }
        Ok(display)
    }
}

unsafe fn subclass(
    api: &Api,
    parent: GType,
    name: &std::ffi::CStr,
    init: Option<unsafe extern "C" fn(Ptr, Ptr)>,
) -> GType {
    let mut query = TypeQuery::default();
    // SAFETY: parent is a live GType; these subclasses add no instance fields.
    unsafe {
        (api.g_type_query)(parent, &raw mut query);
        (api.g_type_register_static_simple)(
            parent,
            name.as_ptr(),
            query.class_size,
            init,
            query.instance_size,
            NULL,
            1 << 6,
        )
    }
}

pub(super) unsafe fn class_fields<T>(api: &Api, class: Ptr) -> *mut T {
    let mut query = TypeQuery::default();
    // SAFETY: these WPE classes directly derive from GObject and their ABI
    // places the virtual function table immediately after GObjectClass.
    unsafe {
        (api.g_type_query)((api.g_object_get_type)(), &raw mut query);
        class.cast::<u8>().add(query.class_size as usize).cast()
    }
}

unsafe extern "C" fn display_init(class: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: GObject calls this with a writable ByardDisplay class.
    unsafe {
        let fields = class_fields::<DisplayClass>(api, class);
        addr_of_mut!((*fields).input_method).write(input_method);
        addr_of_mut!((*fields).connect).write(connect);
        addr_of_mut!((*fields).create_view).write(create_view);
        addr_of_mut!((*fields).formats).write(formats);
        addr_of_mut!((*fields).drm_device).write(drm_device);
        addr_of_mut!((*fields).explicit_sync).write(explicit_sync);
        addr_of_mut!((*fields).create_toplevel).write(create_toplevel);
    }
}

unsafe extern "C" fn view_init(class: Ptr, _data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: GObject calls this with a writable ByardView class.
    unsafe {
        let fields = class_fields::<ViewClass>(api, class);
        addr_of_mut!((*fields).buffers_changed).write(buffers_changed);
        addr_of_mut!((*fields).render_buffer).write(render_buffer);
    }
}

unsafe extern "C" fn drop_display_data(ptr: Ptr) {
    // SAFETY: GObject runs this destructor once for the Box stored on the display.
    drop(unsafe { Box::from_raw(ptr.cast::<DisplayData>()) });
}

unsafe extern "C" fn connect(_display: Ptr, _error: *mut Ptr) -> libc::c_int {
    1
}

unsafe extern "C" fn create_view(display: Ptr) -> Ptr {
    let (Ok(api), Some(types)) = (api(), TYPES.get()) else {
        return NULL;
    };
    // SAFETY: WPE passes the live display. The view's display property takes a reference.
    unsafe { (api.g_object_new)(types.view, c"display".as_ptr(), display, NULL) }
}

unsafe extern "C" fn create_toplevel(display: Ptr, max_views: libc::c_uint) -> Ptr {
    let (Ok(api), Some(types)) = (api(), TYPES.get()) else {
        return NULL;
    };
    // SAFETY: the property arguments match WPEToplevel's construct properties.
    unsafe {
        (api.g_object_new)(
            types.toplevel,
            c"display".as_ptr(),
            display,
            c"max-views".as_ptr(),
            max_views,
            NULL,
        )
    }
}

unsafe extern "C" fn formats(display: Ptr) -> Ptr {
    let Ok(api) = api() else { return NULL };
    // SAFETY: the display holds this data until it finalizes; result is borrowed.
    unsafe {
        (api.g_object_get_data)(display, DISPLAY_DATA.as_ptr())
            .cast::<DisplayData>()
            .as_ref()
    }
    .map_or(NULL, |data| data.formats.ptr())
}

unsafe extern "C" fn drm_device(display: Ptr) -> Ptr {
    let Ok(api) = api() else { return NULL };
    // SAFETY: the display holds this data until it finalizes; result is borrowed.
    unsafe {
        (api.g_object_get_data)(display, DISPLAY_DATA.as_ptr())
            .cast::<DisplayData>()
            .as_ref()
    }
    .map_or(NULL, |data| data.device)
}

unsafe extern "C" fn explicit_sync(_display: Ptr) -> libc::c_int {
    // WPE waits for its rendering fence before render_buffer. Byard returns
    // ownership only after its GPU reads complete, so no release fence is needed.
    0
}

unsafe extern "C" fn input_method(_display: Ptr, view: Ptr) -> Ptr {
    let (Ok(api), Some(types)) = (api(), TYPES.get()) else {
        return NULL;
    };
    // SAFETY: WPE supplies the view and takes the new context reference.
    unsafe {
        let context = (api.g_object_new)(types.ime, c"view".as_ptr(), view, NULL);
        if !context.is_null() {
            super::ime::attach(api, view, context);
        }
        context
    }
}
