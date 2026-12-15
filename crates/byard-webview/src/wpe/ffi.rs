//! Runtime ABI for WPE `WebKit` 2.54, `WPEPlatform` and its `GLib` dependencies.
//! The signatures and class prefixes are from the installed 2.54 headers.

use std::ffi::{CStr, OsStr, c_char, c_double, c_int, c_uint, c_void};
use std::ptr::{NonNull, null_mut};
use std::sync::OnceLock;

use byard::render::PlatformViewError;
use libloading::Library;

pub(super) type Ptr = *mut c_void;
pub(super) type GType = usize;
pub(super) type GCallback = *const c_void;
type ClassInit = unsafe extern "C" fn(Ptr, Ptr);
type Destroy = unsafe extern "C" fn(Ptr);
type FdSource = unsafe extern "C" fn(c_int, c_uint, Ptr) -> c_int;
type TimeoutSource = unsafe extern "C" fn(Ptr) -> c_int;

#[repr(C)]
pub(super) struct Error {
    pub domain: u32,
    pub code: c_int,
    pub message: *const c_char,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct TypeQuery {
    pub gtype: GType,
    pub name: *const c_char,
    pub class_size: c_uint,
    pub instance_size: c_uint,
}

// Prefixes following GObjectClass in WPEDisplayClass and WPEViewClass.
// Unused slots have pointer-sized placeholders, as in the C class tables.
#[repr(C)]
pub(super) struct DisplayClass {
    pub connect: unsafe extern "C" fn(Ptr, *mut Ptr) -> c_int,
    pub create_view: unsafe extern "C" fn(Ptr) -> Ptr,
    egl_display: Ptr,
    keymap: Ptr,
    clipboard: Ptr,
    pub formats: unsafe extern "C" fn(Ptr) -> Ptr,
    n_screens: Ptr,
    screen: Ptr,
    pub drm_device: unsafe extern "C" fn(Ptr) -> Ptr,
    pub explicit_sync: unsafe extern "C" fn(Ptr) -> c_int,
    pub input_method: unsafe extern "C" fn(Ptr, Ptr) -> Ptr,
    pub create_toplevel: unsafe extern "C" fn(Ptr, c_uint) -> Ptr,
}

#[repr(C)]
pub(super) struct ViewClass {
    pub buffers_changed: unsafe extern "C" fn(Ptr, *mut Ptr, c_uint),
    pub render_buffer: unsafe extern "C" fn(Ptr, Ptr, *const c_void, c_uint, *mut Ptr) -> c_int,
}

macro_rules! symbols {
    ($($(#[$attr:meta])* $name:ident: $ty:ty),+ $(,)?) => {
        pub(super) struct Api {
            #[cfg_attr(not(test), expect(dead_code, reason = "kept alive for symbol lifetime and read by test_api"))]
            library: Library,
            $($(#[$attr])* pub $name: $ty,)+
        }

        impl Api {
            unsafe fn symbols(library: Library) -> Result<Self, libloading::Error> {
                Ok(Self {
                    $($(#[$attr])* $name: unsafe {
                        *library.get(concat!(stringify!($name), "\0").as_bytes())?
                    },)+
                    library,
                })
            }
        }
    };
}

symbols! {
    g_strdup: unsafe extern "C" fn(*const c_char) -> *mut c_char,
    g_signal_emit_by_name: unsafe extern "C" fn(Ptr,*const c_char,...),
    wpe_input_method_context_get_type: unsafe extern "C" fn()->GType,
    wpe_input_method_context_get_view: unsafe extern "C" fn(Ptr)->Ptr,
    wpe_input_method_context_get_input_purpose: unsafe extern "C" fn(Ptr)->u32,
    wpe_input_method_context_get_input_hints: unsafe extern "C" fn(Ptr)->u32,
    g_object_get_type: unsafe extern "C" fn() -> GType,
    g_object_new: unsafe extern "C" fn(GType, *const c_char, ...) -> Ptr,
    g_object_ref: unsafe extern "C" fn(Ptr) -> Ptr,
    g_object_unref: unsafe extern "C" fn(Ptr),
    g_object_take_ref: unsafe extern "C" fn(Ptr) -> Ptr,
    g_object_set_data_full: unsafe extern "C" fn(Ptr, *const c_char, Ptr, Option<Destroy>),
    g_object_get_data: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    g_signal_connect_data: unsafe extern "C" fn(Ptr, *const c_char, GCallback, Ptr, Option<Destroy>, c_uint) -> libc::c_ulong,
    g_signal_handler_disconnect: unsafe extern "C" fn(Ptr, libc::c_ulong),
    g_bytes_new: unsafe extern "C" fn(*const c_void, usize) -> Ptr,
    g_bytes_get_data: unsafe extern "C" fn(Ptr, *mut usize) -> *const u8,
    g_bytes_unref: unsafe extern "C" fn(Ptr),
    g_get_user_cache_dir: unsafe extern "C" fn() -> *const c_char,
    g_get_user_special_dir: unsafe extern "C" fn(c_int) -> *const c_char,
    g_timeout_add: unsafe extern "C" fn(c_uint, TimeoutSource, Ptr) -> c_uint,
    g_source_remove: unsafe extern "C" fn(c_uint) -> c_int,
    g_free: unsafe extern "C" fn(Ptr),
    g_type_query: unsafe extern "C" fn(GType, *mut TypeQuery),
    g_type_register_static_simple: unsafe extern "C" fn(GType, *const c_char, c_uint, Option<ClassInit>, c_uint, Ptr, c_uint) -> GType,
    g_type_check_instance_is_a: unsafe extern "C" fn(Ptr, GType) -> c_int,
    g_main_context_default: unsafe extern "C" fn() -> Ptr,
    g_main_context_push_thread_default: unsafe extern "C" fn(Ptr),
    g_main_context_iteration: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    g_unix_fd_add_full: unsafe extern "C" fn(c_int, c_int, c_uint, FdSource, Ptr, Option<Destroy>) -> c_uint,
    wpe_display_get_type: unsafe extern "C" fn() -> GType,
    wpe_display_create_toplevel: unsafe extern "C" fn(Ptr, c_uint) -> Ptr,
    wpe_display_connect: unsafe extern "C" fn(Ptr, *mut Ptr) -> c_int,
    wpe_view_get_type: unsafe extern "C" fn() -> GType,
    wpe_view_get_toplevel: unsafe extern "C" fn(Ptr) -> Ptr,
    wpe_view_set_toplevel: unsafe extern "C" fn(Ptr, Ptr),
    wpe_view_resized: unsafe extern "C" fn(Ptr, c_int, c_int),
    wpe_view_set_visible: unsafe extern "C" fn(Ptr, c_int),
    wpe_view_map: unsafe extern "C" fn(Ptr),
    wpe_view_unmap: unsafe extern "C" fn(Ptr),
    wpe_view_buffer_rendered: unsafe extern "C" fn(Ptr, Ptr),
    wpe_view_buffer_released: unsafe extern "C" fn(Ptr, Ptr),
    wpe_view_event: unsafe extern "C" fn(Ptr, Ptr),
    wpe_view_focus_in: unsafe extern "C" fn(Ptr),
    wpe_view_focus_out: unsafe extern "C" fn(Ptr),
    wpe_event_touch_new: unsafe extern "C" fn(c_uint, Ptr, c_uint, u32, c_uint, u32, c_double, c_double) -> Ptr,
    wpe_event_unref: unsafe extern "C" fn(Ptr),
    wpe_event_pointer_button_new: unsafe extern "C" fn(c_uint, Ptr, c_uint, u32, c_uint, c_uint, c_double, c_double, c_uint) -> Ptr,
    wpe_event_pointer_move_new: unsafe extern "C" fn(c_uint, Ptr, c_uint, u32, c_uint, c_double, c_double, c_double, c_double) -> Ptr,
    wpe_event_scroll_new: unsafe extern "C" fn(Ptr, c_uint, u32, c_uint, c_double, c_double, c_int, c_int, c_double, c_double) -> Ptr,
    wpe_event_keyboard_new: unsafe extern "C" fn(c_uint, Ptr, c_uint, u32, c_uint, c_uint, c_uint) -> Ptr,
    wpe_toplevel_get_type: unsafe extern "C" fn() -> GType,
    wpe_toplevel_resized: unsafe extern "C" fn(Ptr, c_int, c_int),
    wpe_toplevel_scale_changed: unsafe extern "C" fn(Ptr, c_double),
    wpe_toplevel_state_changed: unsafe extern "C" fn(Ptr, c_int),
    wpe_drm_device_new: unsafe extern "C" fn(*const c_char, *const c_char) -> Ptr,
    wpe_drm_device_unref: unsafe extern "C" fn(Ptr),
    wpe_buffer_formats_builder_new: unsafe extern "C" fn(Ptr) -> Ptr,
    wpe_buffer_formats_builder_append_group: unsafe extern "C" fn(Ptr, Ptr, c_int),
    wpe_buffer_formats_builder_append_format: unsafe extern "C" fn(Ptr, u32, u64),
    wpe_buffer_formats_builder_end: unsafe extern "C" fn(Ptr) -> Ptr,
    wpe_buffer_get_width: unsafe extern "C" fn(Ptr) -> c_int,
    wpe_buffer_get_height: unsafe extern "C" fn(Ptr) -> c_int,
    wpe_buffer_dma_buf_get_type: unsafe extern "C" fn() -> GType,
    wpe_buffer_dma_buf_get_format: unsafe extern "C" fn(Ptr) -> u32,
    wpe_buffer_dma_buf_get_modifier: unsafe extern "C" fn(Ptr) -> u64,
    wpe_buffer_dma_buf_get_n_planes: unsafe extern "C" fn(Ptr) -> c_uint,
    wpe_buffer_dma_buf_get_fd: unsafe extern "C" fn(Ptr, c_uint) -> c_int,
    wpe_buffer_dma_buf_get_offset: unsafe extern "C" fn(Ptr, c_uint) -> u32,
    wpe_buffer_dma_buf_get_stride: unsafe extern "C" fn(Ptr, c_uint) -> u32,
    webkit_network_error_quark: unsafe extern "C" fn() -> u32,
    webkit_policy_error_quark: unsafe extern "C" fn() -> u32,
    webkit_web_context_get_type: unsafe extern "C" fn() -> GType,
    webkit_web_context_set_cache_model: unsafe extern "C" fn(Ptr, c_uint),
    webkit_memory_pressure_settings_new: unsafe extern "C" fn() -> Ptr,
    webkit_memory_pressure_settings_free: unsafe extern "C" fn(Ptr),
    webkit_memory_pressure_settings_set_memory_limit: unsafe extern "C" fn(Ptr, c_uint),
    webkit_memory_pressure_settings_set_conservative_threshold: unsafe extern "C" fn(Ptr, c_double),
    webkit_memory_pressure_settings_set_strict_threshold: unsafe extern "C" fn(Ptr, c_double),
    webkit_memory_pressure_settings_set_kill_threshold: unsafe extern "C" fn(Ptr, c_double),
    webkit_memory_pressure_settings_set_poll_interval: unsafe extern "C" fn(Ptr, c_double),
    webkit_network_session_new_ephemeral: unsafe extern "C" fn() -> Ptr,
    webkit_network_session_set_memory_pressure_settings: unsafe extern "C" fn(Ptr),
    webkit_network_session_get_website_data_manager: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_website_data_manager_set_favicons_enabled: unsafe extern "C" fn(Ptr, c_int),
    webkit_web_view_get_type: unsafe extern "C" fn() -> GType,
    webkit_web_view_get_wpe_view: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_web_view_load_uri: unsafe extern "C" fn(Ptr, *const c_char),
    webkit_web_view_get_title: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_web_view_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_web_view_get_estimated_load_progress: unsafe extern "C" fn(Ptr) -> c_double,
    webkit_web_view_go_back: unsafe extern "C" fn(Ptr),
    webkit_web_view_go_forward: unsafe extern "C" fn(Ptr),
    webkit_web_view_reload: unsafe extern "C" fn(Ptr),
    webkit_web_view_stop_loading: unsafe extern "C" fn(Ptr),
    webkit_web_view_set_zoom_level: unsafe extern "C" fn(Ptr, c_double),
    webkit_web_view_download_uri: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    webkit_web_view_execute_editing_command: unsafe extern "C" fn(Ptr, *const c_char),
    webkit_web_view_get_tls_info: unsafe extern "C" fn(Ptr, *mut Ptr, *mut c_uint) -> c_int,
    webkit_web_view_get_find_controller: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_find_controller_get_web_view: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_find_controller_get_search_text: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_find_controller_search: unsafe extern "C" fn(Ptr, *const c_char, c_uint, c_uint),
    webkit_find_controller_search_next: unsafe extern "C" fn(Ptr),
    webkit_find_controller_search_previous: unsafe extern "C" fn(Ptr),
    webkit_find_controller_search_finish: unsafe extern "C" fn(Ptr),
    webkit_context_menu_get_position: unsafe extern "C" fn(Ptr, *mut c_int, *mut c_int) -> c_int,
    webkit_hit_test_result_get_link_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_hit_test_result_get_image_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_hit_test_result_context_is_selection: unsafe extern "C" fn(Ptr) -> c_int,
    webkit_navigation_action_get_request: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_uri_request_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_web_view_get_page_icons: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_image_list_get_length: unsafe extern "C" fn(Ptr) -> usize,
    webkit_image_list_get: unsafe extern "C" fn(Ptr, usize) -> Ptr,
    webkit_image_get_width: unsafe extern "C" fn(Ptr) -> c_int,
    webkit_image_get_height: unsafe extern "C" fn(Ptr) -> c_int,
    webkit_image_get_stride: unsafe extern "C" fn(Ptr) -> c_uint,
    webkit_image_as_bytes: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_download_get_request: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_download_get_web_view: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_download_get_estimated_progress: unsafe extern "C" fn(Ptr) -> c_double,
    webkit_download_set_destination: unsafe extern "C" fn(Ptr, *const c_char),
    webkit_download_get_destination: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_download_cancel: unsafe extern "C" fn(Ptr),
    webkit_web_view_get_session_state: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_web_view_restore_session_state: unsafe extern "C" fn(Ptr, Ptr),
    webkit_web_view_session_state_new: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_web_view_session_state_serialize: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_web_view_session_state_unref: unsafe extern "C" fn(Ptr),
    webkit_web_view_get_back_forward_list: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_back_forward_list_get_length: unsafe extern "C" fn(Ptr) -> c_uint,
    webkit_back_forward_list_get_current_item: unsafe extern "C" fn(Ptr) -> Ptr,
    webkit_back_forward_list_item_get_uri: unsafe extern "C" fn(Ptr) -> *const c_char,
    webkit_web_view_go_to_back_forward_list_item: unsafe extern "C" fn(Ptr, Ptr),
    webkit_web_view_terminate_web_process: unsafe extern "C" fn(Ptr),
    webkit_web_view_try_close: unsafe extern "C" fn(Ptr),
    webkit_web_view_evaluate_javascript: unsafe extern "C" fn(
        Ptr,
        *const c_char,
        libc::ssize_t,
        *const c_char,
        *const c_char,
        Ptr,
        GCallback,
        Ptr,
    ),
    webkit_web_view_evaluate_javascript_finish:
        unsafe extern "C" fn(Ptr, Ptr, *mut Ptr) -> Ptr,
    jsc_value_to_string: unsafe extern "C" fn(Ptr) -> *mut c_char,
    #[cfg(test)]
    webkit_web_view_get_zoom_level: unsafe extern "C" fn(Ptr) -> c_double,
    #[cfg(test)]
    webkit_web_view_get_context: unsafe extern "C" fn(Ptr) -> Ptr,
}

#[cfg(test)]
pub(super) struct TestApi {
    pub wpe_view_get_visible: unsafe extern "C" fn(Ptr) -> c_int,
    pub webkit_memory_pressure_settings_get_memory_limit: unsafe extern "C" fn(Ptr) -> c_uint,
    pub webkit_memory_pressure_settings_get_kill_threshold: unsafe extern "C" fn(Ptr) -> c_double,
}

#[cfg(test)]
pub(super) fn test_api(api: &Api) -> TestApi {
    unsafe fn get<T: Copy>(lib: &Library, name: &[u8]) -> T {
        *unsafe { lib.get::<T>(name) }.expect("test WPE symbol")
    }
    unsafe {
        TestApi {
            wpe_view_get_visible: get(&api.library, b"wpe_view_get_visible\0"),
            webkit_memory_pressure_settings_get_memory_limit: get(
                &api.library,
                b"webkit_memory_pressure_settings_get_memory_limit\0",
            ),
            webkit_memory_pressure_settings_get_kill_threshold: get(
                &api.library,
                b"webkit_memory_pressure_settings_get_kill_threshold\0",
            ),
        }
    }
}

#[cfg(test)]
pub(super) fn has_opened() -> bool {
    API.get().is_some()
}

static API: OnceLock<Result<Api, PlatformViewError>> = OnceLock::new();

pub(super) fn api() -> Result<&'static Api, PlatformViewError> {
    API.get_or_init(|| {
        let path = std::env::var_os("BYARD_WPE_LIBRARY");
        load(
            path.as_deref()
                .unwrap_or_else(|| OsStr::new("libWPEWebKit-2.0.so.1")),
        )
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn load(path: &OsStr) -> Result<Api, PlatformViewError> {
    // SAFETY: WPE and its dependencies are system libraries. The handle is
    // kept for the lifetime of the registered GObject types.
    let library = unsafe { Library::new(path) }.map_err(|error| {
        PlatformViewError::Unsupported(format!("WebView needs WPE WebKit 2.54 ({error})"))
    })?;
    let version = |name: &CStr| {
        // SAFETY: all three version functions have this signature in WPE 2.x.
        unsafe { library.get::<unsafe extern "C" fn() -> c_uint>(name.to_bytes_with_nul()) }
            .map(|symbol| unsafe { symbol() })
            .map_err(|error| PlatformViewError::Unsupported(format!("WPE WebKit: {error}")))
    };
    let major = version(c"webkit_get_major_version")?;
    let minor = version(c"webkit_get_minor_version")?;
    let micro = version(c"webkit_get_micro_version")?;
    if major != 2 || minor < 54 {
        return Err(PlatformViewError::Unsupported(format!(
            "WPE WebKit {major}.{minor}.{micro} is installed, WebView needs WPE WebKit 2.54"
        )));
    }
    // SAFETY: this version exports the 2.54 API, checked against each symbol.
    unsafe { Api::symbols(library) }.map_err(|error| {
        PlatformViewError::Unsupported(format!("WPE WebKit {major}.{minor}.{micro}: {error}"))
    })
}

pub(super) struct Object {
    api: &'static Api,
    ptr: NonNull<c_void>,
}

impl Object {
    // Takes ownership of a full (possibly floating) GObject reference.
    pub unsafe fn from_full(api: &'static Api, ptr: Ptr) -> Option<Self> {
        let ptr = NonNull::new(ptr)?;
        // SAFETY: the caller transfers one reference to a valid GObject.
        unsafe { (api.g_object_take_ref)(ptr.as_ptr()) };
        Some(Self { api, ptr })
    }

    // Keeps a borrowed GObject alive.
    pub unsafe fn retain(api: &'static Api, ptr: Ptr) -> Option<Self> {
        // SAFETY: the caller lends a live GObject for the duration of this call.
        unsafe { Self::from_full(api, (api.g_object_ref)(ptr)) }
    }

    pub fn ptr(&self) -> Ptr {
        self.ptr.as_ptr()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: this type owns one reference, on the WPE thread.
        unsafe { (self.api.g_object_unref)(self.ptr()) };
    }
}

pub(super) const NULL: Ptr = null_mut();
