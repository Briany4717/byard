//! Integration tests for `#[byard::platform_view]` (RFC-0069 §2). A proc macro
//! can only be exercised from outside its own crate, so the expansion is
//! checked here against the real façade the generated code names.

use byard::bridge::HostValue;
use byard::render::{
    Host, NativePropType, NativeProps, PlatformView, PlatformViewError, PlatformViewMeta,
};

/// The Rust half of an embedded web view: props, an event, and state of its own
/// the macro must leave alone.
#[byard::platform_view(name = "WebView")]
#[derive(Default)]
struct WebView {
    #[prop]
    url: String,
    #[prop(layout)]
    zoom: f32,
    #[event]
    title: String,
    /// Not a prop: the OS view the platform half keeps.
    web: Option<u32>,
}

impl PlatformView for WebView {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        self.web = Some(1);
        Ok(())
    }
}

#[test]
fn the_catalog_entry_names_every_prop_and_event() {
    let info = WebView::INFO;
    assert_eq!(info.name, "WebView");
    let props: Vec<(&str, NativePropType, bool)> = info
        .props
        .iter()
        .map(|p| (p.name, p.ty, p.layout))
        .collect();
    assert_eq!(
        props,
        [
            ("url", NativePropType::Str, false),
            ("zoom", NativePropType::Float, true),
        ]
    );
    assert_eq!(info.events, ["title"]);
}

#[test]
fn the_generated_set_prop_assigns_the_declared_fields() {
    let mut view = WebView::default();
    view.set_prop("url", &HostValue::Str("https://example.com".into()));
    view.set_prop("zoom", &HostValue::Float(1.5));
    // A name the view never declared reaches no field.
    view.set_prop("nothing", &HostValue::Int(3));
    assert_eq!(view.url, "https://example.com");
    assert!((view.zoom - 1.5).abs() < f32::EPSILON);
    assert_eq!(view.title, "");
}

#[test]
fn a_platform_view_with_no_props_still_gets_a_catalog_entry() {
    #[byard::platform_view]
    #[derive(Default)]
    struct Video;

    impl PlatformView for Video {
        fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
            Ok(())
        }
    }

    assert_eq!(Video::INFO.name, "Video");
    assert_eq!(Video::INFO.props.len(), 0);
    assert_eq!(Video::INFO.events.len(), 0);
}

#[test]
fn the_macro_makes_an_instance_of_the_registered_type() {
    // It compiles and gives a live view; `Default` is what the macro
    // constructs, as it does for a native view.
    let boxed: Box<dyn PlatformView> = <WebView as PlatformViewMeta>::create();
    assert_eq!(
        std::mem::size_of_val(&*boxed),
        std::mem::size_of::<WebView>()
    );
}

#[byard::platform_view(name = "CommandBrowser")]
#[derive(Default)]
struct CommandBrowser {
    #[prop]
    url: String,
    actions: Vec<String>,
}

#[byard::commands]
impl PlatformView for CommandBrowser {
    fn create(&mut self, _host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        Ok(())
    }

    #[command]
    fn go_back(&mut self) {
        self.actions.push("back".to_string());
    }

    #[command]
    #[byard(rename = "findText")]
    fn find(&mut self, query: String, case_sensitive: bool) {
        let mut entry = query;
        entry.push_str(if case_sensitive { ":true" } else { ":false" });
        self.actions.push(entry);
    }

    #[command]
    fn ping(&mut self, host: &mut Host<'_>) {
        self.actions.push(format!("ping:{}", host.size().width));
    }
}

#[test]
fn platform_view_commands_populate_the_catalog_and_dispatch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let commands = <CommandBrowser as PlatformView>::commands();
    let names: Vec<&str> = commands.iter().map(|c| c.name).collect();
    assert_eq!(names, ["goBack", "findText", "ping"]);
    assert_eq!(commands[0].args, &[]);
    assert_eq!(commands[0].returns, None);
    assert_eq!(
        commands[1].args,
        &[NativePropType::Str, NativePropType::Bool]
    );
    assert_eq!(commands[1].returns, None);
    assert_eq!(commands[2].args, &[]);
    assert_eq!(commands[2].returns, None);

    ONCE.call_once(|| {
        assert!(byard::render::platform::register::<CommandBrowser>());
    });
    let info = byard::render::platform::info("CommandBrowser").expect("registered");
    assert_eq!(info.commands.len(), 3);
    assert_eq!(info.commands[0].name, "goBack");
    assert_eq!(info.commands[1].name, "findText");
    assert_eq!(info.commands[2].name, "ping");

    let mut browser = CommandBrowser::default();
    browser.go_back();
    browser.find("rust".into(), true);
    assert_eq!(browser.actions, ["back", "rust:true"]);
}
