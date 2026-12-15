use byard::MemoryPressure;
use byard::render::{Host, InputEvent, PhysicalSize, PlatformViewError};

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum PageCommand {
    Back,
    Forward,
    Reload,
    Stop,
    Copy,
    Paste,
    SelectAll,
    Find(String, bool),
    FindClear,
    CancelDownload(i64),
    /// Downloads `url` through the page's session, like a link `WebKit`
    /// decided to download.
    Download(String),
    /// Whether `WebKit` draws its own page for a failed load (`true`), or
    /// leaves that to the app.
    ErrorPage(bool),
    Zoom(f64),
}

pub(crate) struct PageInit<'a> {
    pub url: &'a str,
    pub session: &'a str,
    pub awake: bool,
    pub zoom: f64,
    /// Whether `WebKit` draws its page for a failed load.
    pub error_page: bool,
}

pub(crate) trait Engine: Sized {
    type Page;

    fn create(
        &mut self,
        host: &mut Host<'_>,
        init: PageInit<'_>,
    ) -> Result<Self::Page, PlatformViewError>;
    fn load(&mut self, page: &mut Self::Page, url: &str);
    fn restore_session(&mut self, page: &mut Self::Page, session: &str);
    fn command(&mut self, page: &mut Self::Page, command: PageCommand);
    fn resize(&mut self, page: &mut Self::Page, size: PhysicalSize, scale: f64);
    fn set_awake(&mut self, page: &mut Self::Page, awake: bool);
    #[cfg_attr(
        any(not(test), not(target_os = "linux")),
        expect(dead_code, reason = "only the WPE engine's tests read a session back")
    )]
    fn session(&mut self, page: &Self::Page) -> Option<String>;
    fn pressure(&mut self, level: MemoryPressure);
    /// An event Byard routed to the page, in its own logical pixels.
    fn input(&mut self, page: &mut Self::Page, event: &InputEvent);
    /// Byard's focus entered (`true`) or left the page.
    fn focus(&mut self, page: &mut Self::Page, focused: bool);
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub(crate) struct Platform;

#[cfg(not(target_os = "linux"))]
impl Engine for Platform {
    type Page = ();

    fn create(
        &mut self,
        _host: &mut Host<'_>,
        init: PageInit<'_>,
    ) -> Result<Self::Page, PlatformViewError> {
        let _ = (
            init.url,
            init.session,
            init.awake,
            init.zoom,
            init.error_page,
        );
        Err(PlatformViewError::Unsupported(
            "WebView requires WPE WebKit on Linux".into(),
        ))
    }

    fn load(&mut self, _page: &mut Self::Page, _url: &str) {}
    fn restore_session(&mut self, _page: &mut Self::Page, _session: &str) {}
    fn command(&mut self, _page: &mut Self::Page, _command: PageCommand) {}
    fn resize(&mut self, _page: &mut Self::Page, _size: PhysicalSize, _scale: f64) {}
    fn set_awake(&mut self, _page: &mut Self::Page, _awake: bool) {}
    fn session(&mut self, _page: &Self::Page) -> Option<String> {
        None
    }
    fn pressure(&mut self, _level: MemoryPressure) {}
    fn input(&mut self, _page: &mut Self::Page, _event: &InputEvent) {}
    fn focus(&mut self, _page: &mut Self::Page, _focused: bool) {}
}
