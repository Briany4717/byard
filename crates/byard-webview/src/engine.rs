use byard::render::{Host, PhysicalSize, PlatformViewError};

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
}

pub(crate) trait Engine: Sized {
    type Page;

    fn create(
        &mut self,
        host: &mut Host<'_>,
        init: PageInit<'_>,
    ) -> Result<Self::Page, PlatformViewError>;
    fn load(&mut self, page: &mut Self::Page, url: &str);
    fn command(&mut self, page: &mut Self::Page, command: PageCommand);
    fn resize(&mut self, page: &mut Self::Page, size: PhysicalSize, scale: f64);
    fn set_awake(&mut self, page: &mut Self::Page, awake: bool);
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
        let _ = init.url;
        Err(PlatformViewError::Unsupported(
            "WebView requires WPE WebKit on Linux".into(),
        ))
    }

    fn load(&mut self, _page: &mut Self::Page, _url: &str) {}
    fn command(&mut self, _page: &mut Self::Page, _command: PageCommand) {}
    fn resize(&mut self, _page: &mut Self::Page, _size: PhysicalSize, _scale: f64) {}
    fn set_awake(&mut self, _page: &mut Self::Page, _awake: bool) {}
}
