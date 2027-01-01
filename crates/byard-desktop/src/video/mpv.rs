//! The player: mpv's library, opened the first time there is something to play,
//! so a system without it runs the rest and a program that plays nothing does
//! not carry its decoders.

use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::ptr;
use std::sync::{Arc, OnceLock};

use libloading::Library;
use tokio::sync::Notify;

type Handle = *mut c_void;
type Hear = unsafe extern "C" fn(context: *mut c_void);

/// What happened, as `mpv/client.h` lays it out.
#[repr(C)]
struct RawEvent {
    id: c_int,
    error: c_int,
    about: u64,
    data: *mut c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

/// A parameter of a call that draws, as `mpv/render.h` lays it out.
#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

const fn param<T>(kind: c_int, data: *const T) -> Param {
    Param {
        kind,
        data: data.cast_mut().cast(),
    }
}

// `mpv/client.h` and `mpv/render.h`, version 2 of its interface.
const MAJOR: c_ulong = 2;
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_NONE: c_int = 0;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_END_FILE: c_int = 7;
const EVENT_PROPERTY: c_int = 22;
const END_ERROR: c_int = 4;
const PARAM_END: c_int = 0;
const PARAM_API: c_int = 1;
const PARAM_WAIT: c_int = 12;
const PARAM_SKIP: c_int = 13;
const PARAM_SIZE: c_int = 17;
const PARAM_FORMAT: c_int = 18;
const PARAM_STRIDE: c_int = 19;
const PARAM_PIXELS: c_int = 20;
const NEW_FRAME: u64 = 1;

/// Each function there is a use for, by its name.
macro_rules! functions {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            /// Open for as long as the program runs: its threads outlive a
            /// player that was let go.
            _library: Library,
        }

        impl Api {
            #[allow(unsafe_code)]
            fn of(library: Library) -> Result<Self, libloading::Error> {
                Ok(Self {
                    // SAFETY: the types are the ones its headers declare these
                    // with, and the library stays with what came of it.
                    $($name: *unsafe { library.get(concat!(stringify!($name), "\0").as_bytes()) }?,)*
                    _library: library,
                })
            }
        }
    };
}

functions! {
    mpv_client_api_version: fn() -> c_ulong;
    mpv_error_string: fn(c_int) -> *const c_char;
    mpv_create: fn() -> Handle;
    mpv_initialize: fn(Handle) -> c_int;
    mpv_terminate_destroy: fn(Handle);
    mpv_set_option_string: fn(Handle, *const c_char, *const c_char) -> c_int;
    mpv_command_async: fn(Handle, u64, *const *const c_char) -> c_int;
    mpv_observe_property: fn(Handle, u64, *const c_char, c_int) -> c_int;
    mpv_wait_event: fn(Handle, f64) -> *const RawEvent;
    mpv_set_wakeup_callback: fn(Handle, Option<Hear>, *mut c_void);
    mpv_render_context_create: fn(*mut Handle, Handle, *const Param) -> c_int;
    mpv_render_context_set_update_callback: fn(Handle, Option<Hear>, *mut c_void);
    mpv_render_context_update: fn(Handle) -> u64;
    mpv_render_context_render: fn(Handle, *const Param) -> c_int;
    mpv_render_context_free: fn(Handle);
}

/// What a player is made with. What a person set up for the player they open
/// themselves is not for this one.
const OPTIONS: &[(&CStr, &CStr)] = &[
    (c"config", c"no"),
    // Each of these is a script of its own, with a thread and an interpreter.
    (c"load-scripts", c"no"),
    (c"load-stats-overlay", c"no"),
    (c"load-osd-console", c"no"),
    (c"load-console", c"no"),
    (c"load-commands", c"no"),
    (c"load-auto-profiles", c"no"),
    (c"load-select", c"no"),
    (c"load-positioning", c"no"),
    (c"load-context-menu", c"no"),
    (c"ytdl", c"no"),
    (c"terminal", c"no"),
    (c"osc", c"no"),
    (c"osd-level", c"0"),
    (c"input-default-bindings", c"no"),
    (c"input-builtin-bindings", c"no"),
    // A file that names others, as a playlist, does not open them: the program
    // may be allowed this one alone.
    (c"access-references", c"no"),
    (c"audio-display", c"no"),
    (c"idle", c"yes"),
    (c"keep-open", c"yes"),
    // What is over goes on when it is sent back.
    (c"keep-open-pause", c"no"),
    (c"vo", c"libmpv"),
    // The picture is given the shape of its box before it is asked for.
    (c"keepaspect", c"no"),
    (c"video-timing-offset", c"0"),
    // Where its sound goes on Linux: the last of these that it was built with.
    // What it tries after them, SDL, falls over when two players do at once.
    (c"ao", c"alsa"),
    (c"ao", c"pulse,alsa"),
    (c"ao", c"pipewire,pulse,alsa"),
    // Without the card, one thread for each processor keeps as many pictures.
    (c"vd-lavc-threads", c"4"),
    // Decoded by the graphics card where it can, and read back from it.
    (c"hwdec", c"auto-copy-safe"),
    // Enough for what is at hand, where a window of its own keeps 200 MB.
    (c"demuxer-max-bytes", c"24MiB"),
    (c"demuxer-max-back-bytes", c"4MiB"),
    (c"zimg-fast", c"yes"),
    (c"zimg-scaler", c"bilinear"),
];

fn api() -> Result<&'static Api, String> {
    static MPV: OnceLock<Result<Api, String>> = OnceLock::new();
    MPV.get_or_init(open)
        .as_ref()
        .map_err(|why| String::from(why.as_str()))
}

#[allow(unsafe_code)]
fn open() -> Result<Api, String> {
    const NAME: &str = if cfg!(target_os = "macos") {
        "libmpv.2.dylib"
    } else if cfg!(windows) {
        "libmpv-2.dll"
    } else {
        "libmpv.so.2"
    };
    // SAFETY: loading it runs the constructors of its libraries, which set up
    // tables of their own.
    let library = unsafe { Library::new(NAME) }
        .map_err(|_| format!("there is no `{NAME}`, which comes with mpv: install mpv"))?;
    let api = Api::of(library).map_err(|e| format!("`{NAME}` is not the one this knows: {e}"))?;
    // SAFETY: it takes nothing and only gives a number.
    let version = unsafe { (api.mpv_client_api_version)() } >> 16;
    if version != MAJOR {
        return Err(format!(
            "`{NAME}` speaks version {version}, and this, {MAJOR}"
        ));
    }
    Ok(api)
}

/// What a player tells, by the property it watches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Told {
    Time(f64),
    Duration(f64),
    Width(i64),
    Height(i64),
    /// Whether it got to the end of what it plays.
    Over(bool),
    /// It cannot play it, and why.
    Failed(&'static CStr),
}

const WATCHED: &[(&CStr, c_int)] = &[
    (c"time-pos", FORMAT_DOUBLE),
    (c"duration", FORMAT_DOUBLE),
    (c"dwidth", FORMAT_INT64),
    (c"dheight", FORMAT_INT64),
    (c"eof-reached", FORMAT_FLAG),
];

/// A player with nothing in it yet. It blocks for a moment as it is made and as
/// it is dropped.
pub(super) struct Player {
    api: &'static Api,
    handle: Handle,
    render: Handle,
    /// Told of by threads of its own: that something happened, and that there
    /// is a frame to draw.
    pub events: Arc<Notify>,
    pub frames: Arc<Notify>,
}

// SAFETY: its interface may be called from any thread. What draws may be called
// by one at a time, which `&mut` sees to.
#[allow(unsafe_code)]
unsafe impl Send for Player {}

/// Wakes who waits for `context`, a [`Notify`].
#[allow(unsafe_code)]
unsafe extern "C" fn hear(context: *mut c_void) {
    // SAFETY: the player whose callback this is holds the notify, and takes the
    // callback away before it lets go of it.
    unsafe { &*context.cast::<Notify>() }.notify_one();
}

impl Player {
    #[allow(unsafe_code)]
    pub fn new() -> Result<Self, String> {
        let api = api()?;
        // SAFETY: each call is given a handle that was just made and checked,
        // and texts that end in a zero and live through it.
        unsafe {
            let handle = (api.mpv_create)();
            if handle.is_null() {
                return Err(String::from("mpv did not start: there is no memory left"));
            }
            // From here on it is let go whatever fails.
            let mut player = Self {
                api,
                handle,
                render: ptr::null_mut(),
                events: Arc::default(),
                frames: Arc::default(),
            };
            for (name, value) in OPTIONS {
                // One that this version does not have changes nothing.
                (api.mpv_set_option_string)(handle, name.as_ptr(), value.as_ptr());
            }
            player.check((api.mpv_initialize)(handle))?;
            let drawn_by = [
                param(PARAM_API, c"sw".as_ptr()),
                param(PARAM_END, ptr::null::<c_void>()),
            ];
            let made =
                (api.mpv_render_context_create)(&raw mut player.render, handle, drawn_by.as_ptr());
            player.check(made)?;
            for (about, (name, format)) in WATCHED.iter().enumerate() {
                (api.mpv_observe_property)(handle, about as u64, name.as_ptr(), *format);
            }
            let events = Arc::as_ptr(&player.events).cast_mut().cast();
            let frames = Arc::as_ptr(&player.frames).cast_mut().cast();
            (api.mpv_set_wakeup_callback)(handle, Some(hear), events);
            (api.mpv_render_context_set_update_callback)(player.render, Some(hear), frames);
            Ok(player)
        }
    }

    /// What `code` says went wrong.
    #[allow(unsafe_code)]
    fn why(&self, code: c_int) -> &'static CStr {
        // SAFETY: it gives a text of the library's own for any number.
        unsafe { CStr::from_ptr((self.api.mpv_error_string)(code)) }
    }

    fn check(&self, code: c_int) -> Result<(), String> {
        if code >= 0 {
            return Ok(());
        }
        Err(format!(
            "mpv did not start: {}",
            self.why(code).to_string_lossy()
        ))
    }

    /// Has it do `words`, without waiting for it.
    #[allow(unsafe_code)]
    pub fn command(&self, words: &[&str]) {
        // None of them has a zero in it but by mistake, and then it is not done.
        let Ok(words) = words
            .iter()
            .map(|word| CString::new(*word))
            .collect::<Result<Vec<CString>, _>>()
        else {
            return;
        };
        let mut pointers: Vec<*const c_char> = words.iter().map(|word| word.as_ptr()).collect();
        pointers.push(ptr::null());
        // SAFETY: a list of texts that ends in a null, of which it takes copies.
        unsafe { (self.api.mpv_command_async)(self.handle, 0, pointers.as_ptr()) };
    }

    /// The next thing it told, if there is one.
    #[allow(unsafe_code)]
    pub fn told(&mut self) -> Option<Told> {
        loop {
            // SAFETY: what it gives is good until this is called again, and is
            // read before that. Each kind of event has the data its header says.
            unsafe {
                let event = &*(self.api.mpv_wait_event)(self.handle, 0.0);
                match event.id {
                    EVENT_NONE | EVENT_SHUTDOWN => return None,
                    EVENT_END_FILE if !event.data.is_null() => {
                        let end = &*event.data.cast::<EndFile>();
                        if end.reason == END_ERROR {
                            return Some(Told::Failed(self.why(end.error)));
                        }
                    }
                    EVENT_PROPERTY if !event.data.is_null() => {
                        let property = &*event.data.cast::<Property>();
                        if let Some(told) = read(event.about, property) {
                            return Some(told);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether the frame it has to show is another than the one before.
    #[allow(unsafe_code)]
    pub fn has_frame(&mut self) -> bool {
        // SAFETY: the context is this player's, and nobody else draws with it.
        unsafe { (self.api.mpv_render_context_update)(self.render) & NEW_FRAME != 0 }
    }

    /// Draws the frame it has to show as `size` pixels of 8-bit RGBA, in
    /// `pixels`, which has room for them and nothing else.
    #[allow(unsafe_code)]
    pub fn draw(&mut self, size: (u32, u32), pixels: &mut [u8]) {
        let (Ok(width), Ok(height)) = (c_int::try_from(size.0), c_int::try_from(size.1)) else {
            return;
        };
        let stride = size.0 as usize * 4;
        if pixels.len() != stride * size.1 as usize {
            return;
        }
        let size = [width, height];
        let now: c_int = 0;
        let params = [
            param(PARAM_SIZE, size.as_ptr()),
            param(PARAM_FORMAT, c"rgb0".as_ptr()),
            param(PARAM_STRIDE, &raw const stride),
            param(PARAM_PIXELS, pixels.as_mut_ptr().cast_const()),
            param(PARAM_WAIT, &raw const now),
            param(PARAM_END, ptr::null::<c_void>()),
        ];
        // SAFETY: what each parameter points at is of the type its kind has, and
        // lives through the call. It writes `stride` bytes for each of the
        // lines, which is what `pixels` has.
        unsafe { (self.api.mpv_render_context_render)(self.render, params.as_ptr()) };
        // The fourth byte is left as anything.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 0xff;
        }
    }

    /// Lets the frame it has to show go by.
    #[allow(unsafe_code)]
    pub fn skip(&mut self) {
        let yes: c_int = 1;
        let params = [
            param(PARAM_SKIP, &raw const yes),
            param(PARAM_END, ptr::null::<c_void>()),
        ];
        // SAFETY: as in `draw`.
        unsafe { (self.api.mpv_render_context_render)(self.render, params.as_ptr()) };
    }
}

/// What `property`, the one watched as `about`, says now.
#[allow(unsafe_code)]
unsafe fn read(about: u64, property: &Property) -> Option<Told> {
    let (_, format) = WATCHED.get(usize::try_from(about).ok()?)?;
    if property.format != *format || property.data.is_null() {
        // It has none for now, as one of a file that is not open.
        return None;
    }
    // SAFETY: the data is of the type of its format, which was checked.
    unsafe {
        let double = || *property.data.cast::<f64>();
        let whole = || *property.data.cast::<i64>();
        Some(match about {
            0 => Told::Time(double()),
            1 => Told::Duration(double()),
            2 => Told::Width(whole()),
            3 => Told::Height(whole()),
            _ => Told::Over(*property.data.cast::<c_int>() != 0),
        })
    }
}

impl Drop for Player {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: what draws goes first, as its header asks, and neither is used
        // again. With the callbacks gone nobody has what they pointed at.
        unsafe {
            if !self.render.is_null() {
                (self.api.mpv_render_context_set_update_callback)(
                    self.render,
                    None,
                    ptr::null_mut(),
                );
                (self.api.mpv_render_context_free)(self.render);
            }
            (self.api.mpv_set_wakeup_callback)(self.handle, None, ptr::null_mut());
            (self.api.mpv_terminate_destroy)(self.handle);
        }
    }
}
