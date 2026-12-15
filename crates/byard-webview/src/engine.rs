use byard::render::{Host, InputEvent, PhysicalSize, PlatformViewError};

#[derive(Clone, Copy)]
pub(crate) enum PageCommand {
    Back,
    Forward,
    Reload,
    Stop,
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
        let _ = init.url;
        Err(PlatformViewError::Unsupported(
            "WebView requires WPE WebKit on Linux".into(),
        ))
    }

    fn load(&mut self, _page: &mut Self::Page, _url: &str) {}
    fn command(&mut self, _page: &mut Self::Page, _command: PageCommand) {}
    fn resize(&mut self, _page: &mut Self::Page, _size: PhysicalSize, _scale: f64) {}
    fn set_awake(&mut self, _page: &mut Self::Page, _awake: bool) {}
    fn input(&mut self, _page: &mut Self::Page, _event: &InputEvent) {}
    fn focus(&mut self, _page: &mut Self::Page, _focused: bool) {}
}
