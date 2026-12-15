use byard::MemoryPressure;
use byard::render::{Host, PhysicalSize, PlatformViewError};

#[derive(Clone, Copy)]
pub(crate) enum PageCommand {
    Back,
    Forward,
    Reload,
    Stop,
}

pub(crate) struct PageInit<'a> {
    pub url: &'a str,
    pub session: &'a str,
    pub awake: bool,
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
        let _ = (init.url, init.session, init.awake);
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
}
