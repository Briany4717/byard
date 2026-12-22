//! `#[byard::commands]` (RFC-0070 §4): the catalog and the dispatch a native
//! view exposes to byld, checked against the real façade the generated code
//! names.

use byard::bridge::HostValue;
use byard::render::{Layout, NativePropType, NativeView, NativeViewInfo, RenderCtx};

#[byard::native_view(name = "CommandChart")]
#[derive(Default)]
struct CommandChart {
    total: i64,
}

#[byard::commands]
impl NativeView for CommandChart {
    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    #[command]
    fn bump(&mut self, by: i64) -> i64 {
        self.total += by;
        self.total
    }

    #[command]
    fn fail(&mut self) -> Result<i64, String> {
        self.total = -1;
        Err("no data".to_string())
    }

    #[command]
    fn ping(&mut self) {
        self.total = 0;
    }

    /// Notes the level it was given, to show whether it ran.
    #[command]
    fn dim(&mut self, by: u8) -> i64 {
        self.total = i64::from(by);
        self.total
    }

    /// The byld spelling is the Rust one in camelCase unless renamed.
    #[byard(rename = "seekTo")]
    #[command]
    fn seek(&mut self, at: i64) -> bool {
        self.total = at;
        at > 0
    }

    /// A multiword Rust name, to pin the camelCase spelling byld calls:
    /// `zoom_in` is `zoomIn`, as a controller method is.
    #[command]
    fn zoom_in(&mut self) {
        self.total = 0;
    }
}

#[test]
fn the_catalog_is_read_off_the_command_methods() {
    let commands = <CommandChart as NativeView>::commands();
    let names: Vec<&str> = commands.iter().map(|c| c.name).collect();
    assert_eq!(names, ["bump", "fail", "ping", "dim", "seekTo", "zoomIn"]);
    assert_eq!(commands[0].args, &[NativePropType::Int]);
    assert_eq!(commands[0].returns, Some(NativePropType::Int));
    assert_eq!(commands[1].returns, Some(NativePropType::Int));
    assert_eq!(commands[2].returns, None, "`()` returns nothing");
    assert_eq!(commands[4].args, &[NativePropType::Int]);
    assert_eq!(commands[4].returns, Some(NativePropType::Bool));
    assert_eq!(commands[5].returns, None);
}

#[test]
fn registering_a_view_keeps_its_commands_in_the_catalog() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        assert!(byard::render::registry::register::<CommandChart>());
    });
    let info: NativeViewInfo = byard::render::registry::info("CommandChart").expect("registered");
    assert_eq!(info.commands.len(), 6);
    assert_eq!(info.commands[4].name, "seekTo");
    assert_eq!(info.commands[5].name, "zoomIn");
}

#[test]
fn a_command_runs_and_its_value_comes_back() {
    let mut view = CommandChart::default();
    assert_eq!(
        view.invoke_command("bump", vec![HostValue::Int(2)]),
        Ok(HostValue::Int(2))
    );
    assert_eq!(
        view.invoke_command("bump", vec![HostValue::Int(5)]),
        Ok(HostValue::Int(7)),
        "the command changed the view it ran on"
    );
    assert_eq!(view.invoke_command("ping", vec![]), Ok(HostValue::Unit));
    assert_eq!(
        view.invoke_command("seekTo", vec![HostValue::Int(10)]),
        Ok(HostValue::Bool(true))
    );
}

#[test]
fn a_text_error_arrives_as_a_record_with_kind_and_message() {
    let mut view = CommandChart::default();
    let Err(error) = view.invoke_command("fail", vec![]) else {
        panic!("the command fails");
    };
    assert_eq!(
        error,
        HostValue::Record(vec![
            ("kind".to_string(), HostValue::Str("command".to_string())),
            ("message".to_string(), HostValue::Str("no data".to_string())),
        ])
    );
}

#[test]
fn a_number_a_command_cannot_hold_is_an_error_reply_and_it_does_not_run() {
    let mut view = CommandChart::default();
    let Err(error) = view.invoke_command("dim", vec![HostValue::Int(300)]) else {
        panic!("300 is no `u8`");
    };
    assert_eq!(
        error.field("message"),
        Some(&HostValue::Str(
            "`dim` cannot take its argument `by`: 300 is not a `u8`, which goes from 0 to 255"
                .to_string()
        ))
    );
    assert_eq!(view.total, 0, "it did not run");
}

#[test]
fn an_unknown_command_is_an_error_reply_not_a_panic() {
    let mut view = CommandChart::default();
    let Err(error) = view.invoke_command("nope", vec![]) else {
        panic!("there is no such command");
    };
    assert_eq!(
        error.field("kind"),
        Some(&HostValue::Str("unknown_command".to_string()))
    );
}
